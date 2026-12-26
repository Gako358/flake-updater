//! Integration tests for the `run activate|roll-back|clean` runner against
//! a fake store, fake `nix-env`/`nix-store` and fake switch scripts, all
//! reached only through Rust parameters on [`runner::Tools`] -- never
//! through a command line, an environment variable or D-Bus, which is how
//! the real binary only ever builds [`runner::Tools::real`].

#[path = "../src/runner.rs"]
#[allow(dead_code)]
mod runner;
#[path = "../src/validate.rs"]
#[allow(dead_code)]
mod validate;

use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use flake_updater_contracts::activation::{ActivationKind, ActivationOutcome, ActivationState};

const FAKE_HASH: &str = "0123456789abcdfghijklmnpqrsvwxyz";

fn own_uid() -> u32 {
    rustix::process::getuid().as_raw()
}

fn write_executable(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    let mut perms = std::fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms).unwrap();
}

/// A fake store, profile, run directory and `nix-env`/`nix-store`/switch
/// scripts under one tempdir, wired into a [`runner::Tools`].
struct Sandbox {
    dir: tempfile::TempDir,
    tools: runner::Tools,
}

const NIX_ENV_OK: &str = r#"
profile="$2"; shift 2
case "$1" in
  --set)
    tmp="$profile.tmp.$$"
    ln -sfn "$2" "$tmp"
    mv -T "$tmp" "$profile"
    exit 0
    ;;
  --delete-generations)
    shift
    dir=$(dirname "$profile"); base=$(basename "$profile")
    for n in "$@"; do rm -f "$dir/$base-$n-link"; done
    exit 0
    ;;
esac
exit 1
"#;

const NIX_ENV_SET_FAILS: &str = r#"
exit 1
"#;

/// Deletes only the first requested generation link, then fails: a
/// partial failure that still needs the missing link restored.
const NIX_ENV_DELETE_PARTIALLY_FAILS: &str = r#"
profile="$2"; shift 2
case "$1" in
  --set) exit 0 ;;
  --delete-generations)
    shift
    dir=$(dirname "$profile"); base=$(basename "$profile")
    rm -f "$dir/$base-$1-link"
    exit 1
    ;;
esac
exit 1
"#;

const NIX_STORE_OK: &str = r#"
case "$1" in
  --check-validity) [ -e "$2" ] && exit 0 || exit 1 ;;
  --gc)
    echo "deleting '/nix/store/aaaa'"
    echo "deleting '/nix/store/bbbb'"
    echo "2 store paths deleted, 1.5 GiB freed"
    exit 0
    ;;
esac
exit 1
"#;

const NIX_STORE_GC_FAILS: &str = r#"
case "$1" in
  --check-validity) [ -e "$2" ] && exit 0 || exit 1 ;;
  --gc) echo "gc failed" >&2; exit 1 ;;
esac
exit 1
"#;

fn switch_script(check_exit: i32, check_message: &str, after_exit: i32) -> String {
    format!(
        r#"
case "$1" in
  check)
    {message}
    exit {check_exit}
    ;;
  switch|boot)
    exit {after_exit}
    ;;
esac
exit 1
"#,
        message = if check_message.is_empty() {
            String::new()
        } else {
            format!("echo \"{check_message}\"")
        }
    )
}

/// A switch script that, on `switch` or `boot`, reads `report_path` itself
/// and fails unless it already contains `"profile_changed":true`, so the
/// runner's own report on disk is checked at the moment the switch starts.
fn switch_script_requiring_profile_changed_on_disk(report_path: &Path) -> String {
    format!(
        r#"
case "$1" in
  check) exit 0 ;;
  switch|boot)
    if ! grep -q '"profile_changed":true' "{path}"; then
      echo "profile_changed was not true on disk before the switch started" >&2
      exit 1
    fi
    exit 0
    ;;
esac
exit 1
"#,
        path = report_path.display()
    )
}

impl Sandbox {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let nix_env = dir.path().join("nix-env");
        let nix_store = dir.path().join("nix-store");
        write_executable(&nix_env, NIX_ENV_OK);
        write_executable(&nix_store, NIX_STORE_OK);
        let tools = runner::Tools {
            nix_env,
            nix_store,
            run_dir: dir.path().join("run"),
            state_dir: dir.path().join("state"),
            gcroots_dir: dir.path().join("gcroots"),
            system_profile: dir.path().join("profiles/system"),
            current_system_link: dir.path().join("run/current-system"),
            booted_system_link: dir.path().join("run/booted-system"),
            current_system_file: dir.path().join("run/current-system/system"),
            required_owner: own_uid(),
            store_prefix: format!("{}/", dir.path().join("store").display()),
            gc_progress_interval: Duration::from_secs(2),
        };
        std::fs::create_dir_all(dir.path().join("profiles")).unwrap();
        std::fs::create_dir_all(dir.path().join("store")).unwrap();
        Sandbox { dir, tools }
    }

    fn nix_env_script(&mut self, body: &str) {
        write_executable(&self.tools.nix_env, body);
    }

    fn nix_store_script(&mut self, body: &str) {
        write_executable(&self.tools.nix_store, body);
    }

    /// Creates a fake `/nix/store/<hash>-<name>` toplevel with the given
    /// switch script body, owned by the test's own uid (never real root).
    fn toplevel(&self, name: &str, switch_body: &str) -> String {
        let path: PathBuf =
            PathBuf::from(&self.tools.store_prefix).join(format!("{FAKE_HASH}-{name}"));
        std::fs::create_dir_all(path.join("bin")).unwrap();
        for entry in ["activate", "init-interface-version", "nixos-version"] {
            std::fs::write(path.join(entry), "x").unwrap();
        }
        std::fs::write(path.join("system"), "x86_64-linux\n").unwrap();
        write_executable(&path.join("bin/switch-to-configuration"), switch_body);
        path.to_str().unwrap().to_string()
    }

    /// Overwrites an existing toplevel's switch script, for tests that
    /// need the same toplevel to behave differently across attempts.
    fn replace_switch(&self, toplevel: &str, switch_body: &str) {
        write_executable(
            &Path::new(toplevel).join("bin/switch-to-configuration"),
            switch_body,
        );
    }

    /// `current_system_link` symlinks straight at `toplevel`, so
    /// `current_system_file` (`.../current-system/system`) resolves
    /// through it to that toplevel's own `system` file, exactly as in
    /// production.
    fn set_running_system(&self, toplevel: &str) {
        std::fs::create_dir_all(self.dir.path().join("run")).unwrap();
        let _ = std::fs::remove_file(&self.tools.current_system_link);
        symlink(toplevel, &self.tools.current_system_link).unwrap();
    }

    fn set_booted_system(&self, toplevel: &str) {
        std::fs::create_dir_all(self.dir.path().join("run")).unwrap();
        let _ = std::fs::remove_file(&self.tools.booted_system_link);
        symlink(toplevel, &self.tools.booted_system_link).unwrap();
    }

    fn set_profile(&self, toplevel: &str) {
        let _ = std::fs::remove_file(&self.tools.system_profile);
        symlink(toplevel, &self.tools.system_profile).unwrap();
    }

    fn add_generation(&self, number: u32, toplevel: &str) -> PathBuf {
        let link = self
            .tools
            .system_profile
            .with_file_name(format!("system-{number}-link"));
        let _ = std::fs::remove_file(&link);
        symlink(toplevel, &link).unwrap();
        link
    }

    fn pin_rollback(&self, toplevel: &str) {
        std::fs::create_dir_all(&self.tools.gcroots_dir).unwrap();
        let link = self.tools.gcroots_dir.join("flake-updater-rollback");
        let _ = std::fs::remove_file(&link);
        symlink(toplevel, &link).unwrap();
    }

    fn rollback_json(&self) -> serde_json::Value {
        let text = std::fs::read_to_string(self.tools.state_dir.join("rollback.json")).unwrap();
        serde_json::from_str(&text).unwrap()
    }
}

fn setup(sandbox: &Sandbox, toplevel: &str) {
    sandbox.set_running_system(toplevel);
    sandbox.set_booted_system(toplevel);
    sandbox.set_profile(toplevel);
}

// --- Activate: exit codes 0, 1, 2, 4, 100 (mode `switch`) ---

#[test]
fn activate_exit_0_is_switched() {
    let sandbox = Sandbox::new();
    let old = sandbox.toplevel("old", &switch_script(0, "", 0));
    setup(&sandbox, &old);
    let new = sandbox.toplevel("new", &switch_script(0, "", 0));

    let report = runner::activate(
        &sandbox.tools,
        "0123456789abcdef0123456789abcdef",
        1000,
        &new,
    );

    assert_eq!(report.state, ActivationState::Finished);
    assert_eq!(report.outcome, Some(ActivationOutcome::Switched));
    assert_eq!(report.exit_code, Some(0));
    assert!(report.profile_changed);
    assert_eq!(report.previous_toplevel.as_deref(), Some(old.as_str()));
}

#[test]
fn activate_exit_1_is_failed() {
    let sandbox = Sandbox::new();
    let old = sandbox.toplevel("old", &switch_script(0, "", 1));
    setup(&sandbox, &old);
    let new = sandbox.toplevel("new", &switch_script(0, "", 1));

    let report = runner::activate(
        &sandbox.tools,
        "1123456789abcdef0123456789abcdef",
        1000,
        &new,
    );

    assert_eq!(report.outcome, Some(ActivationOutcome::Failed));
    assert_eq!(report.exit_code, Some(1));
}

#[test]
fn activate_exit_2_is_failed() {
    let sandbox = Sandbox::new();
    let old = sandbox.toplevel("old", &switch_script(0, "", 2));
    setup(&sandbox, &old);
    let new = sandbox.toplevel("new", &switch_script(0, "", 2));

    let report = runner::activate(
        &sandbox.tools,
        "2123456789abcdef0123456789abcdef",
        1000,
        &new,
    );

    assert_eq!(report.outcome, Some(ActivationOutcome::Failed));
    assert_eq!(report.exit_code, Some(2));
}

#[test]
fn activate_exit_4_is_switched_with_failures() {
    let sandbox = Sandbox::new();
    let old = sandbox.toplevel("old", &switch_script(0, "", 4));
    setup(&sandbox, &old);
    let new = sandbox.toplevel("new", &switch_script(0, "", 4));

    let report = runner::activate(
        &sandbox.tools,
        "4123456789abcdef0123456789abcdef",
        1000,
        &new,
    );

    assert_eq!(
        report.outcome,
        Some(ActivationOutcome::SwitchedWithFailures)
    );
    assert_eq!(report.exit_code, Some(4));
}

#[test]
fn activate_exit_100_is_next_boot() {
    let sandbox = Sandbox::new();
    let old = sandbox.toplevel("old", &switch_script(0, "", 100));
    setup(&sandbox, &old);
    let new = sandbox.toplevel("new", &switch_script(0, "", 100));

    let report = runner::activate(
        &sandbox.tools,
        "a123456789abcdef0123456789abcdef",
        1000,
        &new,
    );

    assert_eq!(report.outcome, Some(ActivationOutcome::NextBoot));
    assert_eq!(report.exit_code, Some(100));
}

#[test]
fn a_switch_inhibitor_leads_to_boot_mode() {
    let sandbox = Sandbox::new();
    // `check` fails for a reason other than the lock, so mode becomes `boot`.
    let old = sandbox.toplevel("old", &switch_script(1, "switch inhibited", 0));
    setup(&sandbox, &old);
    let new = sandbox.toplevel("new", &switch_script(1, "switch inhibited", 0));

    let report = runner::activate(
        &sandbox.tools,
        "b123456789abcdef0123456789abcdef",
        1000,
        &new,
    );

    assert_eq!(report.outcome, Some(ActivationOutcome::NextBoot));
    assert!(report.profile_changed);
}

#[test]
fn lock_contention_during_check_fails_with_nothing_changed() {
    let sandbox = Sandbox::new();
    let old = sandbox.toplevel("old", &switch_script(1, "Could not acquire lock", 0));
    setup(&sandbox, &old);
    let new = sandbox.toplevel("new", &switch_script(1, "Could not acquire lock", 0));

    let report = runner::activate(
        &sandbox.tools,
        "c123456789abcdef0123456789abcdef",
        1000,
        &new,
    );

    assert_eq!(report.outcome, Some(ActivationOutcome::Failed));
    assert!(!report.profile_changed);
    assert_eq!(
        report.message.as_deref(),
        Some("Another update is already running.")
    );
    // The profile was never touched, so it still points at the old toplevel.
    assert_eq!(
        std::fs::canonicalize(&sandbox.tools.system_profile)
            .unwrap()
            .to_str(),
        Some(old.as_str())
    );
}

#[test]
fn a_syntactically_bad_toplevel_is_rejected() {
    let sandbox = Sandbox::new();
    let old = sandbox.toplevel("old", &switch_script(0, "", 0));
    setup(&sandbox, &old);

    let report = runner::activate(
        &sandbox.tools,
        "d123456789abcdef0123456789abcdef",
        1000,
        "/etc/passwd",
    );

    assert_eq!(report.outcome, Some(ActivationOutcome::Failed));
    assert!(!report.profile_changed);
}

#[test]
fn a_symlinked_toplevel_is_rejected() {
    let sandbox = Sandbox::new();
    let old = sandbox.toplevel("old", &switch_script(0, "", 0));
    setup(&sandbox, &old);
    let real = sandbox.toplevel("real", &switch_script(0, "", 0));
    let link = PathBuf::from(&sandbox.tools.store_prefix).join(format!("{FAKE_HASH}-linked"));
    symlink(&real, &link).unwrap();

    let report = runner::activate(
        &sandbox.tools,
        "e123456789abcdef0123456789abcdef",
        1000,
        link.to_str().unwrap(),
    );

    assert_eq!(report.outcome, Some(ActivationOutcome::Failed));
    assert!(!report.profile_changed);
}

#[test]
fn activate_without_a_prior_unsettled_record_does_not_report_profile_changed_when_set_fails() {
    let mut sandbox = Sandbox::new();
    let old = sandbox.toplevel("old", &switch_script(0, "", 0));
    setup(&sandbox, &old);
    let new = sandbox.toplevel("new", &switch_script(0, "", 0));
    sandbox.nix_env_script(NIX_ENV_SET_FAILS);

    let report = runner::activate(
        &sandbox.tools,
        "4223456789abcdef0123456789abcdef",
        1000,
        &new,
    );

    assert_eq!(report.outcome, Some(ActivationOutcome::Failed));
    assert!(!report.profile_changed);
}

#[test]
fn activate_reports_profile_changed_when_an_unsettled_record_already_existed_even_if_set_fails() {
    let mut sandbox = Sandbox::new();
    let old = sandbox.toplevel("old", &switch_script(0, "", 0));
    setup(&sandbox, &old);
    // The switch itself fails, after `nix-env --set` succeeds, leaving an
    // unsettled rollback record behind.
    let broken = sandbox.toplevel("broken", &switch_script(0, "", 1));

    let first = runner::activate(
        &sandbox.tools,
        "4023456789abcdef0123456789abcdef",
        1000,
        &broken,
    );
    assert_eq!(first.outcome, Some(ActivationOutcome::Failed));
    assert!(first.profile_changed);
    let record = sandbox.rollback_json();
    assert_eq!(record["settled"], false);

    // A second attempt whose own `nix-env --set` fails outright: since an
    // unsettled record already existed, the system already differs from
    // the last working one, so `profile_changed` must stay true.
    sandbox.nix_env_script(NIX_ENV_SET_FAILS);
    let second = runner::activate(
        &sandbox.tools,
        "4123456789abcdef0123456789abcdef",
        1000,
        &broken,
    );

    assert_eq!(second.outcome, Some(ActivationOutcome::Failed));
    assert!(second.profile_changed);
}

#[test]
fn activate_writes_profile_changed_to_disk_before_the_switch_runs() {
    let sandbox = Sandbox::new();
    let old = sandbox.toplevel("old", &switch_script(0, "", 0));
    setup(&sandbox, &old);
    let operation_id = "4223456789abcdef0123456789abcdef";
    let report_path = sandbox.tools.run_dir.join(format!("{operation_id}.json"));
    // The switch script checks the on-disk report itself: if a kill during
    // the switch left a stale report, this would be the first thing to see
    // it, before the runner's own final write.
    let new = sandbox.toplevel(
        "new",
        &switch_script_requiring_profile_changed_on_disk(&report_path),
    );

    let report = runner::activate(&sandbox.tools, operation_id, 1000, &new);

    assert_eq!(report.outcome, Some(ActivationOutcome::Switched));
    assert!(report.profile_changed);
}

// --- Roll back ---

#[test]
fn roll_back_restores_the_previous_system() {
    let sandbox = Sandbox::new();
    let old = sandbox.toplevel("old", &switch_script(0, "", 0));
    setup(&sandbox, &old);
    let new = sandbox.toplevel("new", &switch_script(0, "", 1)); // activation fails

    let activate_report = runner::activate(
        &sandbox.tools,
        "f123456789abcdef0123456789abcdef",
        1000,
        &new,
    );
    assert_eq!(activate_report.outcome, Some(ActivationOutcome::Failed));
    let rollback = sandbox.rollback_json();
    assert_eq!(rollback["settled"], false);
    assert_eq!(rollback["toplevel"], old);

    let roll_back_report =
        runner::roll_back(&sandbox.tools, "0223456789abcdef0123456789abcdef", 1000);

    assert_eq!(roll_back_report.kind, ActivationKind::RollBack);
    assert_eq!(roll_back_report.outcome, Some(ActivationOutcome::Switched));
    assert_eq!(roll_back_report.toplevel, old);
    assert!(roll_back_report.profile_changed);
    assert_eq!(
        std::fs::canonicalize(&sandbox.tools.system_profile)
            .unwrap()
            .to_str(),
        Some(old.as_str())
    );
    let settled = sandbox.rollback_json();
    assert_eq!(settled["settled"], true);
}

#[test]
fn roll_back_keeps_the_original_target_across_a_failed_retry() {
    let sandbox = Sandbox::new();
    let old = sandbox.toplevel("old", &switch_script(0, "", 0));
    setup(&sandbox, &old);
    let new = sandbox.toplevel("new", &switch_script(0, "", 1));

    let first = runner::activate(
        &sandbox.tools,
        "1223456789abcdef0123456789abcdef",
        1000,
        &new,
    );
    assert_eq!(first.outcome, Some(ActivationOutcome::Failed));
    // Retry: same bad target, a new operation id. The rollback record must
    // still point at `old`, not at whatever the profile now reads (it may
    // already have been set to `new` by the first attempt).
    let second = runner::activate(
        &sandbox.tools,
        "1323456789abcdef0123456789abcdef",
        1000,
        &new,
    );
    assert_eq!(second.outcome, Some(ActivationOutcome::Failed));
    let rollback = sandbox.rollback_json();
    assert_eq!(rollback["toplevel"], old);
    assert_eq!(rollback["operation_id"], "1323456789abcdef0123456789abcdef");

    let roll_back_report =
        runner::roll_back(&sandbox.tools, "1423456789abcdef0123456789abcdef", 1000);
    assert_eq!(roll_back_report.outcome, Some(ActivationOutcome::Switched));
    assert_eq!(roll_back_report.toplevel, old);
}

#[test]
fn roll_back_fails_without_a_rollback_record() {
    let sandbox = Sandbox::new();
    let old = sandbox.toplevel("old", &switch_script(0, "", 0));
    setup(&sandbox, &old);

    let report = runner::roll_back(&sandbox.tools, "1523456789abcdef0123456789abcdef", 1000);
    assert_eq!(report.outcome, Some(ActivationOutcome::Failed));
}

#[test]
fn roll_back_fails_when_the_record_belongs_to_another_uid() {
    let sandbox = Sandbox::new();
    let old = sandbox.toplevel("old", &switch_script(0, "", 0));
    setup(&sandbox, &old);
    let new = sandbox.toplevel("new", &switch_script(0, "", 1));
    runner::activate(
        &sandbox.tools,
        "1623456789abcdef0123456789abcdef",
        1000,
        &new,
    );

    let report = runner::roll_back(&sandbox.tools, "1723456789abcdef0123456789abcdef", 2000);
    assert_eq!(report.outcome, Some(ActivationOutcome::Failed));
}

// --- Continuing a rollback record, activate_at_boot and the legacy fallback ---

/// A switch script that fails if invoked with `switch`: only `check` and
/// `boot` succeed, so a test can prove a caller never requests `switch`.
fn switch_script_boot_only() -> String {
    r#"
case "$1" in
  check) exit 0 ;;
  boot) exit 0 ;;
  switch) echo "switch must not be called" >&2; exit 1 ;;
esac
exit 1
"#
    .to_string()
}

#[test]
fn two_failed_sets_of_the_same_target_in_a_row_both_report_profile_changed_false() {
    let mut sandbox = Sandbox::new();
    let old = sandbox.toplevel("old", &switch_script(0, "", 0));
    setup(&sandbox, &old);
    let new = sandbox.toplevel("new", &switch_script(0, "", 0));
    sandbox.nix_env_script(NIX_ENV_SET_FAILS);

    let first = runner::activate(
        &sandbox.tools,
        "8023456789abcdef0123456789abcdef",
        1000,
        &new,
    );
    assert_eq!(first.outcome, Some(ActivationOutcome::Failed));
    assert!(!first.profile_changed);

    // The profile never moved after the first attempt either, so a
    // continuation decided only by the record's own toplevel matching the
    // (unchanged) current profile would wrongly report this as diverged.
    let second = runner::activate(
        &sandbox.tools,
        "8123456789abcdef0123456789abcdef",
        1000,
        &new,
    );
    assert_eq!(second.outcome, Some(ActivationOutcome::Failed));
    assert!(!second.profile_changed);
}

#[test]
fn roll_back_from_a_to_b_restores_a_and_a_second_roll_back_is_a_no_op() {
    let sandbox = Sandbox::new();
    let a = sandbox.toplevel("a", &switch_script(0, "", 0));
    setup(&sandbox, &a);
    let b = sandbox.toplevel("b", &switch_script(0, "", 0));

    let activate_report =
        runner::activate(&sandbox.tools, "6023456789abcdef0123456789abcdef", 1000, &b);
    assert_eq!(activate_report.outcome, Some(ActivationOutcome::Switched));
    assert_eq!(sandbox.rollback_json()["settled"], true);

    let first = runner::roll_back(&sandbox.tools, "6123456789abcdef0123456789abcdef", 1000);
    assert_eq!(first.outcome, Some(ActivationOutcome::Switched));
    assert_eq!(first.toplevel, a);
    assert_eq!(
        std::fs::canonicalize(&sandbox.tools.system_profile)
            .unwrap()
            .to_str(),
        Some(a.as_str())
    );

    let second = runner::roll_back(&sandbox.tools, "6223456789abcdef0123456789abcdef", 1000);
    assert_eq!(second.outcome, Some(ActivationOutcome::Switched));
    assert_eq!(second.toplevel, a);
    assert_eq!(
        std::fs::canonicalize(&sandbox.tools.system_profile)
            .unwrap()
            .to_str(),
        Some(a.as_str())
    );
}

#[test]
fn roll_back_after_b_and_c_both_fail_restores_a() {
    let sandbox = Sandbox::new();
    let a = sandbox.toplevel("a", &switch_script(0, "", 0));
    setup(&sandbox, &a);
    let b = sandbox.toplevel("b", &switch_script(0, "", 1));
    let c = sandbox.toplevel("c", &switch_script(0, "", 1));

    let activate_b = runner::activate(&sandbox.tools, "6323456789abcdef0123456789abcdef", 1000, &b);
    assert_eq!(activate_b.outcome, Some(ActivationOutcome::Failed));
    let activate_c = runner::activate(&sandbox.tools, "6423456789abcdef0123456789abcdef", 1000, &c);
    assert_eq!(activate_c.outcome, Some(ActivationOutcome::Failed));
    let record = sandbox.rollback_json();
    assert_eq!(record["toplevel"], a);

    let roll_back = runner::roll_back(&sandbox.tools, "6523456789abcdef0123456789abcdef", 1000);
    assert_eq!(roll_back.outcome, Some(ActivationOutcome::Switched));
    assert_eq!(roll_back.toplevel, a);
}

#[test]
fn roll_back_is_refused_after_the_profile_was_changed_another_way() {
    let sandbox = Sandbox::new();
    let a = sandbox.toplevel("a", &switch_script(0, "", 0));
    setup(&sandbox, &a);
    let b = sandbox.toplevel("b", &switch_script(0, "", 0));
    let activate_b = runner::activate(&sandbox.tools, "6623456789abcdef0123456789abcdef", 1000, &b);
    assert_eq!(activate_b.outcome, Some(ActivationOutcome::Switched));

    let e = sandbox.toplevel("e", &switch_script(0, "", 0));
    sandbox.set_profile(&e);

    let report = runner::roll_back(&sandbox.tools, "6723456789abcdef0123456789abcdef", 1000);

    assert_eq!(report.outcome, Some(ActivationOutcome::Failed));
    assert_eq!(
        report.message.as_deref(),
        Some("The system was changed in another way.")
    );
    assert_eq!(
        std::fs::canonicalize(&sandbox.tools.system_profile)
            .unwrap()
            .to_str(),
        Some(e.as_str())
    );
}

#[test]
fn a_record_is_replaced_when_the_profile_changed_externally_before_the_next_install() {
    let mut sandbox = Sandbox::new();
    let a = sandbox.toplevel("a", &switch_script(0, "", 0));
    setup(&sandbox, &a);
    let b = sandbox.toplevel("b", &switch_script(0, "", 1));
    let activate_b = runner::activate(&sandbox.tools, "6823456789abcdef0123456789abcdef", 1000, &b);
    assert_eq!(activate_b.outcome, Some(ActivationOutcome::Failed));
    let record = sandbox.rollback_json();
    assert_eq!(record["toplevel"], a);

    let e = sandbox.toplevel("e", &switch_script(0, "", 0));
    sandbox.set_profile(&e);

    let f = sandbox.toplevel("f", &switch_script(0, "", 0));
    sandbox.nix_env_script(NIX_ENV_SET_FAILS);
    let activate_f = runner::activate(&sandbox.tools, "6923456789abcdef0123456789abcdef", 1000, &f);

    assert_eq!(activate_f.outcome, Some(ActivationOutcome::Failed));
    // The profile was never touched by this attempt: `nix-env --set` was
    // made to fail outright, and this is a fresh record (the old one was
    // not continued), so `profile_changed` must stay false.
    assert!(!activate_f.profile_changed);
    let new_record = sandbox.rollback_json();
    assert_eq!(new_record["toplevel"], e);
}

#[test]
fn a_roll_back_whose_set_fails_leaves_settled_unchanged_and_allows_a_retry() {
    let mut sandbox = Sandbox::new();
    let old = sandbox.toplevel("old", &switch_script(0, "", 0));
    setup(&sandbox, &old);
    let broken = sandbox.toplevel("broken", &switch_script(0, "", 1));
    let activate_report = runner::activate(
        &sandbox.tools,
        "7023456789abcdef0123456789abcdef",
        1000,
        &broken,
    );
    assert_eq!(activate_report.outcome, Some(ActivationOutcome::Failed));
    assert_eq!(sandbox.rollback_json()["settled"], false);

    sandbox.nix_env_script(NIX_ENV_SET_FAILS);
    let first_roll_back =
        runner::roll_back(&sandbox.tools, "7123456789abcdef0123456789abcdef", 1000);
    assert_eq!(first_roll_back.outcome, Some(ActivationOutcome::Failed));
    assert_eq!(sandbox.rollback_json()["settled"], false);

    sandbox.nix_env_script(NIX_ENV_OK);
    let second_roll_back =
        runner::roll_back(&sandbox.tools, "7223456789abcdef0123456789abcdef", 1000);
    assert_eq!(second_roll_back.outcome, Some(ActivationOutcome::Switched));
    assert_eq!(second_roll_back.toplevel, old);
    assert_eq!(sandbox.rollback_json()["settled"], true);
}

#[test]
fn activate_at_boot_always_uses_boot_mode_and_reports_next_boot() {
    let sandbox = Sandbox::new();
    let old = sandbox.toplevel("old", &switch_script(0, "", 0));
    setup(&sandbox, &old);
    // `check` succeeds, which would normally select mode `switch`; the
    // target's own script fails if `switch` is ever called.
    let new = sandbox.toplevel("new", &switch_script_boot_only());

    let report = runner::activate_at_boot(
        &sandbox.tools,
        "7323456789abcdef0123456789abcdef",
        1000,
        &new,
    );

    assert_eq!(report.outcome, Some(ActivationOutcome::NextBoot));
    assert!(report.profile_changed);
}

#[test]
fn activate_at_boot_lock_contention_changes_nothing() {
    let sandbox = Sandbox::new();
    let old = sandbox.toplevel("old", &switch_script(1, "Could not acquire lock", 0));
    setup(&sandbox, &old);
    let new = sandbox.toplevel("new", &switch_script(1, "Could not acquire lock", 0));

    let report = runner::activate_at_boot(
        &sandbox.tools,
        "7423456789abcdef0123456789abcdef",
        1000,
        &new,
    );

    assert_eq!(report.outcome, Some(ActivationOutcome::Failed));
    assert!(!report.profile_changed);
    assert_eq!(
        std::fs::canonicalize(&sandbox.tools.system_profile)
            .unwrap()
            .to_str(),
        Some(old.as_str())
    );
}

#[test]
fn a_legacy_run_only_record_without_attempted_is_continued_and_still_allows_roll_back_after_a_failed_install()
 {
    let mut sandbox = Sandbox::new();
    let old = sandbox.toplevel("old", &switch_script(0, "", 0));
    setup(&sandbox, &old);
    // A record left behind by a helper from before `state_dir` existed:
    // only in the old `/run` location, unsettled, without the new
    // `attempted` field.
    std::fs::create_dir_all(&sandbox.tools.run_dir).unwrap();
    std::fs::write(
        sandbox.tools.run_dir.join("rollback.json"),
        serde_json::json!({
            "operation_id": "7523456789abcdef0123456789abcdef",
            "uid": 1000,
            "toplevel": old,
            "settled": false,
        })
        .to_string(),
    )
    .unwrap();

    let next = sandbox.toplevel("next", &switch_script(0, "", 0));
    sandbox.nix_env_script(NIX_ENV_SET_FAILS);
    let install = runner::activate(
        &sandbox.tools,
        "7623456789abcdef0123456789abcdef",
        1000,
        &next,
    );
    assert_eq!(install.outcome, Some(ActivationOutcome::Failed));

    // The missing `attempted` field reads as empty (unknown), so the
    // legacy record is continued: the current profile is added first,
    // then the new system, in that order.
    let continued = sandbox.rollback_json();
    assert_eq!(continued["toplevel"], old);
    assert_eq!(continued["attempted"], serde_json::json!([old, next]));

    sandbox.nix_env_script(NIX_ENV_OK);
    let roll_back = runner::roll_back(&sandbox.tools, "7723456789abcdef0123456789abcdef", 1000);

    assert_eq!(roll_back.outcome, Some(ActivationOutcome::Switched));
    assert_eq!(roll_back.toplevel, old);
}

#[test]
fn the_state_directory_is_created_with_mode_0700() {
    let sandbox = Sandbox::new();
    let old = sandbox.toplevel("old", &switch_script(0, "", 0));
    setup(&sandbox, &old);
    let new = sandbox.toplevel("new", &switch_script(0, "", 0));

    runner::activate(
        &sandbox.tools,
        "7823456789abcdef0123456789abcdef",
        1000,
        &new,
    );

    let mode = std::fs::metadata(&sandbox.tools.state_dir)
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o700);
}

#[test]
fn write_rollback_refuses_a_symlinked_state_directory() {
    let sandbox = Sandbox::new();
    let old = sandbox.toplevel("old", &switch_script(0, "", 0));
    setup(&sandbox, &old);
    let new = sandbox.toplevel("new", &switch_script(0, "", 0));

    // Pre-created before the runner's first write, as an attacker might.
    let elsewhere = sandbox.dir.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    symlink(&elsewhere, &sandbox.tools.state_dir).unwrap();

    let report = runner::activate(
        &sandbox.tools,
        "7923456789abcdef0123456789abcdef",
        1000,
        &new,
    );

    assert_eq!(report.outcome, Some(ActivationOutcome::Failed));
    assert!(!report.profile_changed);
    assert_eq!(
        std::fs::canonicalize(&sandbox.tools.system_profile)
            .unwrap()
            .to_str(),
        Some(old.as_str())
    );
    assert!(!elsewhere.join("rollback.json").exists());
}

#[test]
fn write_rollback_restores_mode_0700_on_an_existing_state_directory() {
    let sandbox = Sandbox::new();
    let old = sandbox.toplevel("old", &switch_script(0, "", 0));
    setup(&sandbox, &old);
    let new = sandbox.toplevel("new", &switch_script(0, "", 0));

    std::fs::create_dir_all(&sandbox.tools.state_dir).unwrap();
    let mut perms = std::fs::metadata(&sandbox.tools.state_dir)
        .unwrap()
        .permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&sandbox.tools.state_dir, perms).unwrap();

    let report = runner::activate(
        &sandbox.tools,
        "8423456789abcdef0123456789abcdef",
        1000,
        &new,
    );

    assert_eq!(report.outcome, Some(ActivationOutcome::Switched));
    let mode = std::fs::metadata(&sandbox.tools.state_dir)
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o700);
}

// --- Clean ---

fn setup_clean_sandbox(sandbox: &Sandbox, generation_count: u32) -> (String, Vec<(u32, String)>) {
    let current = sandbox.toplevel("current", &switch_script(0, "", 0));
    sandbox.set_running_system(&current);
    sandbox.set_booted_system(&current);
    sandbox.set_profile(&current);
    let mut generations = Vec::new();
    for n in 1..=generation_count {
        let top = if n == generation_count {
            current.clone()
        } else {
            sandbox.toplevel(&format!("gen{n}"), &switch_script(0, "", 0))
        };
        sandbox.add_generation(n, &top);
        generations.push((n, top));
    }
    (current, generations)
}

#[test]
fn clean_removes_approved_generations_and_reports_freed() {
    let mut sandbox = Sandbox::new();
    let (_, generations) = setup_clean_sandbox(&sandbox, 5);
    sandbox.nix_store_script(NIX_STORE_OK);
    let approved: Vec<u32> = (1..=3).collect();

    let report = runner::clean(
        &sandbox.tools,
        "2023456789abcdef0123456789abcdef",
        1000,
        2,
        &approved,
    );

    assert_eq!(report.outcome, Some(ActivationOutcome::Cleaned));
    assert_eq!(report.removed, 3);
    assert_eq!(report.freed.as_deref(), Some("1.5 GiB"));
    for (number, _) in generations.iter().take(3) {
        let link = sandbox
            .tools
            .system_profile
            .with_file_name(format!("system-{number}-link"));
        assert!(
            std::fs::symlink_metadata(&link).is_err(),
            "generation {number} should be gone"
        );
    }
}

#[test]
fn clean_is_a_no_op_when_the_approved_set_is_empty_after_recomputing() {
    let sandbox = Sandbox::new();
    setup_clean_sandbox(&sandbox, 3);

    // Dialog approved generation 1, but by the time the runner recomputes
    // the removable set (e.g. `keep` grew), nothing is left to remove.
    let report = runner::clean(
        &sandbox.tools,
        "2123456789abcdef0123456789abcdef",
        1000,
        3,
        &[1],
    );

    assert_eq!(report.outcome, Some(ActivationOutcome::Cleaned));
    assert_eq!(report.removed, 0);
    assert!(
        std::fs::symlink_metadata(sandbox.tools.system_profile.with_file_name("system-1-link"))
            .is_ok()
    );
}

#[test]
fn clean_only_removes_the_intersection_of_approved_and_still_removable() {
    let sandbox = Sandbox::new();
    setup_clean_sandbox(&sandbox, 5);

    // Dialog approved 1 and 2; by runner time generation 2 became
    // protected (e.g. it is now the rollback target).
    let gen2 =
        std::fs::read_link(sandbox.tools.system_profile.with_file_name("system-2-link")).unwrap();
    sandbox.pin_rollback(gen2.to_str().unwrap());

    let report = runner::clean(
        &sandbox.tools,
        "2223456789abcdef0123456789abcdef",
        1000,
        2,
        &[1, 2],
    );

    assert_eq!(report.outcome, Some(ActivationOutcome::Cleaned));
    assert_eq!(report.removed, 1);
    assert!(
        std::fs::symlink_metadata(sandbox.tools.system_profile.with_file_name("system-1-link"))
            .is_err()
    );
    assert!(
        std::fs::symlink_metadata(sandbox.tools.system_profile.with_file_name("system-2-link"))
            .is_ok()
    );
}

#[test]
fn clean_never_removes_protected_generations_regardless_of_the_approved_set() {
    let sandbox = Sandbox::new();
    let (current, generations) = setup_clean_sandbox(&sandbox, 4);
    let booted = generations[0].1.clone();
    sandbox.set_booted_system(&booted);
    sandbox.pin_rollback(&generations[1].1);

    // Approve every generation number, including the current, booted and
    // rollback-protected ones.
    let report = runner::clean(
        &sandbox.tools,
        "2323456789abcdef0123456789abcdef",
        1000,
        2,
        &[1, 2, 3, 4],
    );

    assert_eq!(report.outcome, Some(ActivationOutcome::Cleaned));
    // 1 (booted) and 2 (rollback target) stay; 3 and 4 are within the kept 2
    // newest already, so nothing at all is removed here.
    assert_eq!(report.removed, 0);
    let _ = current;
}

#[test]
fn clean_restores_links_when_delete_generations_fails() {
    let mut sandbox = Sandbox::new();
    setup_clean_sandbox(&sandbox, 3);
    sandbox.nix_env_script(NIX_ENV_DELETE_PARTIALLY_FAILS);

    let report = runner::clean(
        &sandbox.tools,
        "2423456789abcdef0123456789abcdef",
        1000,
        2,
        &[1],
    );

    assert_eq!(report.outcome, Some(ActivationOutcome::Failed));
    assert_eq!(
        report.message.as_deref(),
        Some("No generations were removed.")
    );
    assert!(
        std::fs::symlink_metadata(sandbox.tools.system_profile.with_file_name("system-1-link"))
            .is_ok()
    );
}

#[test]
fn clean_restores_links_on_boot_menu_lock_contention() {
    let mut sandbox = Sandbox::new();
    let (current, _) = setup_clean_sandbox(&sandbox, 3);
    // Replace the current toplevel's switch script so `boot` itself (not
    // `check`, which clean's boot refresh never calls) reports a lock.
    write_executable(
        &Path::new(&current).join("bin/switch-to-configuration"),
        "echo \"Could not acquire lock\"\nexit 1\n",
    );
    sandbox.nix_env_script(NIX_ENV_OK);

    let report = runner::clean(
        &sandbox.tools,
        "2523456789abcdef0123456789abcdef",
        1000,
        2,
        &[1],
    );

    assert_eq!(report.outcome, Some(ActivationOutcome::Failed));
    assert_eq!(
        report.message.as_deref(),
        Some("Another update is already running. No generations were removed.")
    );
    assert!(
        std::fs::symlink_metadata(sandbox.tools.system_profile.with_file_name("system-1-link"))
            .is_ok()
    );
}

#[test]
fn clean_restores_links_when_the_boot_menu_refresh_otherwise_fails() {
    let sandbox = Sandbox::new();
    let (current, _) = setup_clean_sandbox(&sandbox, 3);
    write_executable(
        &Path::new(&current).join("bin/switch-to-configuration"),
        &switch_script(1, "some other failure", 3),
    );

    let report = runner::clean(
        &sandbox.tools,
        "2623456789abcdef0123456789abcdef",
        1000,
        2,
        &[1],
    );

    assert_eq!(report.outcome, Some(ActivationOutcome::Failed));
    assert_eq!(
        report.message.as_deref(),
        Some("The boot menu could not be refreshed. No generations were removed.")
    );
    assert!(
        std::fs::symlink_metadata(sandbox.tools.system_profile.with_file_name("system-1-link"))
            .is_ok()
    );
}

#[test]
fn clean_keeps_the_removal_when_only_garbage_collection_fails() {
    let mut sandbox = Sandbox::new();
    setup_clean_sandbox(&sandbox, 3);
    sandbox.nix_store_script(NIX_STORE_GC_FAILS);

    let report = runner::clean(
        &sandbox.tools,
        "2723456789abcdef0123456789abcdef",
        1000,
        2,
        &[1],
    );

    assert_eq!(report.outcome, Some(ActivationOutcome::Failed));
    assert_eq!(report.removed, 1);
    assert_eq!(
        report.message.as_deref(),
        Some("1 generation was removed, but unused packages could not be deleted.")
    );
    assert!(
        std::fs::symlink_metadata(sandbox.tools.system_profile.with_file_name("system-1-link"))
            .is_err()
    );
}

#[test]
fn clean_fails_closed_when_set_cannot_run() {
    let mut sandbox = Sandbox::new();
    setup_clean_sandbox(&sandbox, 3);
    sandbox.nix_env_script(NIX_ENV_SET_FAILS);

    // `set` isn't used by clean, but delete-generations with the "exit 1"
    // script must still fail closed without removing anything.
    let report = runner::clean(
        &sandbox.tools,
        "2823456789abcdef0123456789abcdef",
        1000,
        2,
        &[1],
    );

    assert_eq!(report.outcome, Some(ActivationOutcome::Failed));
    assert!(
        std::fs::symlink_metadata(sandbox.tools.system_profile.with_file_name("system-1-link"))
            .is_ok()
    );
}

#[test]
fn clean_keeps_the_removal_message_plural_for_more_than_one() {
    let mut sandbox = Sandbox::new();
    setup_clean_sandbox(&sandbox, 4);
    sandbox.nix_store_script(NIX_STORE_GC_FAILS);

    let report = runner::clean(
        &sandbox.tools,
        "2923456789abcdef0123456789abcdef",
        1000,
        2,
        &[1, 2],
    );

    assert_eq!(report.outcome, Some(ActivationOutcome::Failed));
    assert_eq!(report.removed, 2);
    assert_eq!(
        report.message.as_deref(),
        Some("2 generations were removed, but unused packages could not be deleted.")
    );
}

#[test]
fn clean_reports_a_running_count_of_deleted_paths_while_garbage_collecting() {
    let mut sandbox = Sandbox::new();
    setup_clean_sandbox(&sandbox, 3);
    sandbox.tools.gc_progress_interval = Duration::from_millis(10);
    // Both stdout ("deleting '...'") and stderr (noise) are written while
    // the process keeps running, so a reader blocking on either pipe would
    // stall this script before it reaches the final summary line.
    sandbox.nix_store_script(
        r#"
case "$1" in
  --check-validity) [ -e "$2" ] && exit 0 || exit 1 ;;
  --gc)
    for i in 1 2 3 4 5 6; do
      echo "deleting '/nix/store/x$i'"
      echo "noise $i" >&2
      sleep 0.05
    done
    echo "6 store paths deleted, 2.0 GiB freed"
    exit 0
    ;;
esac
exit 1
"#,
    );
    let operation_id = "3023456789abcdef0123456789abcdef";
    let tools = sandbox.tools.clone();
    let handle = std::thread::spawn(move || runner::clean(&tools, operation_id, 1000, 2, &[1]));

    let mut saw_progress = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !handle.is_finished() && Instant::now() < deadline {
        if let Some(report) = runner::read_report(&sandbox.tools, operation_id)
            && report.message.as_deref().is_some_and(|message| {
                message.contains("Deleting unused packages (") && message.contains("so far")
            })
        {
            saw_progress = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let report = handle.join().unwrap();

    assert!(
        saw_progress,
        "expected at least one progress update while nix-store --gc ran"
    );
    assert_eq!(report.outcome, Some(ActivationOutcome::Cleaned));
    assert_eq!(report.removed, 1);
    assert_eq!(report.freed.as_deref(), Some("2.0 GiB"));
}

#[test]
fn a_second_roll_back_with_the_same_failed_operation_id_is_still_accepted_after_a_failed_first_attempt()
 {
    let sandbox = Sandbox::new();
    let old = sandbox.toplevel("old", &switch_script(0, "", 0));
    setup(&sandbox, &old);
    let new = sandbox.toplevel("new", &switch_script(0, "", 1));

    // The id the engine keeps sending as `failed_operation_id` for every
    // roll-back retry: the failed activation's own id, never the roll-back
    // attempts' own (fresh, differing) operation ids.
    let failed_operation_id = "3123456789abcdef0123456789abcdef";
    let activate_report = runner::activate(&sandbox.tools, failed_operation_id, 1000, &new);
    assert_eq!(activate_report.outcome, Some(ActivationOutcome::Failed));

    sandbox.replace_switch(&old, &switch_script(0, "", 1));
    let first = runner::roll_back(&sandbox.tools, "3223456789abcdef0123456789abcdef", 1000);
    assert_eq!(first.outcome, Some(ActivationOutcome::Failed));

    // After a failed roll-back, the record must still identify the same
    // failed activation (operation_id unchanged, still unsettled), so a
    // service-level match against the same `failed_operation_id` still
    // succeeds for a retry with a new operation_id.
    let record = sandbox.rollback_json();
    assert_eq!(record["operation_id"], failed_operation_id);
    assert_eq!(record["settled"], false);

    sandbox.replace_switch(&old, &switch_script(0, "", 0));
    let second = runner::roll_back(&sandbox.tools, "3323456789abcdef0123456789abcdef", 1000);

    assert_eq!(second.outcome, Some(ActivationOutcome::Switched));
    assert_eq!(second.toplevel, old);
    let settled = sandbox.rollback_json();
    assert_eq!(settled["operation_id"], failed_operation_id);
    assert_eq!(settled["settled"], true);
}
