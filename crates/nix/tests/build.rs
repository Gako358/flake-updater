use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use flake_updater_contracts::config::TargetKind;
use flake_updater_contracts::state::{ActivationRecord, BuildFailure};
use flake_updater_contracts::status::ChangeKind;
use flake_updater_nix::{
    CancelToken, NixTools, SystemPaths, build, built_at, check, closure_diff, configurations,
    generations, in_closure, needs_restart, out_path, profile_toplevel, restart_required,
    running_system, source_path,
};
use tempfile::tempdir;

fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&path, body).unwrap();
    let mut permissions = fs::metadata(&path).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).unwrap();
    path
}

fn tools(nix: PathBuf) -> NixTools {
    NixTools {
        nix,
        env: Vec::new(),
    }
}

fn base_paths(dir: &Path) -> SystemPaths {
    SystemPaths {
        current_system: dir.join("current-system"),
        booted_system: dir.join("booted-system"),
        home_profile: dir.join("home-profile"),
        system_profile: dir.join("profiles/system"),
        rollback_root: dir.join("rollback-root"),
        home_rollback: dir.join("home-rollback.json"),
    }
}

// ---------------------------------------------------------------------
// AC-06: build progress, cancellation and the authentication hint.
// ---------------------------------------------------------------------

#[test]
fn build_reports_monotonic_progress_and_tolerates_malformed_log_lines() {
    let dir = tempdir().unwrap();
    let fixture = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/build.jsonl"
    ))
    .unwrap();
    let script = format!(
        "#!/bin/sh\ncat <<'NIXFIXTURE' >&2\n{fixture}NIXFIXTURE\necho '/nix/store/zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz-example-system'\n"
    );
    let nix = write_script(dir.path(), "nix", &script);
    let cancel = CancelToken::default();
    let mut percents = Vec::new();
    let out_link = dir.path().join("pending-build");

    let outcome = build(
        &tools(nix),
        "flake#installable",
        &out_link,
        "",
        &cancel,
        &mut |progress| {
            percents.push(progress.percent);
        },
    )
    .unwrap();

    assert_eq!(
        outcome.toplevel,
        "/nix/store/zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz-example-system"
    );
    assert_eq!(outcome.downloaded_bytes, 2_000_000);
    assert!(outcome.closure.is_none(), "no previous toplevel was given");
    assert!(!percents.is_empty());
    let mut previous = 0u8;
    for percent in percents {
        assert!(
            percent >= previous,
            "percent went from {previous} to {percent}"
        );
        previous = percent;
    }
}

#[test]
fn build_failure_gets_the_authentication_hint() {
    let dir = tempdir().unwrap();
    let fixture = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/failure.jsonl"
    ))
    .unwrap();
    let script = format!("#!/bin/sh\ncat <<'NIXFIXTURE' >&2\n{fixture}NIXFIXTURE\nexit 1\n");
    let nix = write_script(dir.path(), "nix", &script);
    let cancel = CancelToken::default();
    let out_link = dir.path().join("pending-build");

    let result = build(
        &tools(nix),
        "flake#installable",
        &out_link,
        "",
        &cancel,
        &mut |_| {},
    );

    match result {
        Err(BuildFailure::Failed { message, log }) => {
            assert!(message.contains("HTTP error 403"));
            assert!(message.contains("An input may need authentication"));
            assert!(!log.is_empty());
        }
        other => panic!("expected an authentication failure, got {other:?}"),
    }
}

#[test]
fn cancel_kills_child_processes() {
    let dir = tempdir().unwrap();
    let pidfile = dir.path().join("sleep.pid");
    let script = "#!/bin/sh\ntrap 'exit 130' INT TERM\nsleep 50 &\necho $! > \"$PIDFILE\"\nwait\n";
    let nix = write_script(dir.path(), "nix", script);
    let tools = NixTools {
        nix,
        env: vec![(
            "PIDFILE".to_string(),
            pidfile.to_string_lossy().into_owned(),
        )],
    };
    let cancel = CancelToken::default();
    let out_link = dir.path().join("pending-build");

    let watcher_cancel = cancel.clone();
    let pidfile_watch = pidfile.clone();
    let watcher = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !pidfile_watch.exists() {
            assert!(
                Instant::now() < deadline,
                "the fake nix script never started"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(50));
        watcher_cancel.cancel();
    });

    let result = build(
        &tools,
        "flake#installable",
        &out_link,
        "",
        &cancel,
        &mut |_| {},
    );
    watcher.join().unwrap();
    assert!(
        matches!(result, Err(BuildFailure::Cancelled)),
        "expected Cancelled, got {result:?}"
    );

    let pid: i32 = fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let still_running = std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .status()
        .unwrap()
        .success();
    assert!(
        !still_running,
        "the background child of the fake nix script should have been killed too"
    );
}

// ---------------------------------------------------------------------
// AC-02, AC-04: flake check.
// ---------------------------------------------------------------------

#[test]
fn check_passes_the_flake_and_no_lock_file_flag() {
    let dir = tempdir().unwrap();
    let recorded = dir.path().join("args.txt");
    let script = format!("#!/bin/sh\necho \"$@\" > {}\n", recorded.display());
    let nix = write_script(dir.path(), "nix", &script);
    let cancel = CancelToken::default();

    let result = check(&tools(nix), "git+file:///repo", &cancel, &mut |_| {});

    assert!(result.is_ok(), "expected success, got {result:?}");
    let args = fs::read_to_string(&recorded).unwrap();
    assert!(args.contains("flake check"));
    assert!(args.contains("--no-write-lock-file"));
    assert!(args.contains("git+file:///repo"));
}

#[test]
fn a_failing_check_names_the_step() {
    let dir = tempdir().unwrap();
    let script = "#!/bin/sh
cat <<'NIXFIXTURE' >&2
@nix {\"action\":\"msg\",\"level\":0,\"msg\":\"flake check failed for host\"}
NIXFIXTURE
exit 1
";
    let nix = write_script(dir.path(), "nix", script);
    let cancel = CancelToken::default();

    let result = check(&tools(nix), "git+file:///repo", &cancel, &mut |_| {});

    match result {
        Err(BuildFailure::Failed { message, .. }) => {
            assert_eq!(
                message,
                "nix flake check failed: flake check failed for host"
            );
        }
        other => panic!("expected a failure, got {other:?}"),
    }
}

#[test]
fn a_cancelled_check_kills_its_children() {
    let dir = tempdir().unwrap();
    let pidfile = dir.path().join("sleep.pid");
    let script = "#!/bin/sh\ntrap 'exit 130' INT TERM\nsleep 50 &\necho $! > \"$PIDFILE\"\nwait\n";
    let nix = write_script(dir.path(), "nix", script);
    let tools = NixTools {
        nix,
        env: vec![(
            "PIDFILE".to_string(),
            pidfile.to_string_lossy().into_owned(),
        )],
    };
    let cancel = CancelToken::default();

    let watcher_cancel = cancel.clone();
    let pidfile_watch = pidfile.clone();
    let watcher = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !pidfile_watch.exists() {
            assert!(
                Instant::now() < deadline,
                "the fake nix script never started"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(50));
        watcher_cancel.cancel();
    });

    let result = check(&tools, "git+file:///repo", &cancel, &mut |_| {});
    watcher.join().unwrap();
    assert!(
        matches!(result, Err(BuildFailure::Cancelled)),
        "expected Cancelled, got {result:?}"
    );

    let pid: i32 = fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let still_running = std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .status()
        .unwrap()
        .success();
    assert!(
        !still_running,
        "the background child of the fake nix script should have been killed too"
    );
}

#[test]
fn a_missing_configuration_names_the_option() {
    let dir = tempdir().unwrap();
    let script = "#!/bin/sh
cat <<'NIXFIXTURE' >&2
@nix {\"action\":\"msg\",\"level\":0,\"msg\":\"error: flake does not provide attribute nixosConfigurations.foo\"}
NIXFIXTURE
exit 1
";
    let nix = write_script(dir.path(), "nix", script);
    let cancel = CancelToken::default();
    let out_link = dir.path().join("pending-build");

    let result = build(
        &tools(nix),
        "flake#installable",
        &out_link,
        "",
        &cancel,
        &mut |_| {},
    );

    match result {
        Err(BuildFailure::Failed { message, .. }) => {
            assert!(message.contains("does not provide attribute"));
            assert!(message.contains(
                "Set services.flake-updater.settings.configuration to the name of this computer's configuration."
            ));
        }
        other => panic!("expected a failure, got {other:?}"),
    }
}

// ---------------------------------------------------------------------
// Closure diff, including version splitting.
// ---------------------------------------------------------------------

#[test]
fn closure_diff_compares_version_sets_per_name_and_sums_sizes() {
    let dir = tempdir().unwrap();
    let script = r#"#!/bin/sh
last=""
for a in "$@"; do last="$a"; done
case "$last" in
  *old-root*)
    cat <<'EOF'
/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-hello-2.11 100
/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-world-1.0 200
/nix/store/cccccccccccccccccccccccccccccccc-removed-pkg-1.0 50
/nix/store/ffffffffffffffffffffffffffffffff-source 10
EOF
    ;;
  *new-root*)
    cat <<'EOF'
/nix/store/dddddddddddddddddddddddddddddddd-hello-2.12 110
/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-world-1.0 200
/nix/store/eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee-added-pkg-1.0 70
/nix/store/11111111111111111111111111111111-source 12
EOF
    ;;
  *)
    exit 1
    ;;
esac
"#;
    let nix = write_script(dir.path(), "nix", script);

    let diff = closure_diff(&tools(nix), "/nix/store/old-root", "/nix/store/new-root").unwrap();

    assert_eq!(diff.old_size, 360);
    assert_eq!(diff.new_size, 392);
    assert_eq!(
        diff.packages.len(),
        3,
        "world and source are unchanged or without a version: {:?}",
        diff.packages
    );

    let hello = diff.packages.iter().find(|p| p.name == "hello").unwrap();
    assert_eq!(hello.kind, ChangeKind::Changed);
    assert_eq!(hello.old, vec!["2.11".to_string()]);
    assert_eq!(hello.new, vec!["2.12".to_string()]);

    let removed = diff
        .packages
        .iter()
        .find(|p| p.name == "removed-pkg")
        .unwrap();
    assert_eq!(removed.kind, ChangeKind::Removed);
    assert!(removed.new.is_empty());

    let added = diff
        .packages
        .iter()
        .find(|p| p.name == "added-pkg")
        .unwrap();
    assert_eq!(added.kind, ChangeKind::Added);
    assert!(added.old.is_empty());

    assert!(
        diff.packages.iter().all(|p| p.name != "world"),
        "unchanged packages are dropped"
    );
    assert!(
        diff.packages.iter().all(|p| p.name != "source"),
        "names without a version on either side are dropped"
    );
}

// ---------------------------------------------------------------------
// Generations, restart_required and built_at: filesystem only, no Nix call.
// ---------------------------------------------------------------------

#[test]
fn generations_reads_links_next_to_the_profile_and_marks_protected_toplevels() {
    let dir = tempdir().unwrap();
    let profiles = dir.path().join("profiles");
    fs::create_dir_all(&profiles).unwrap();

    let store_v1 = dir.path().join("store/system-v1");
    let store_v2 = dir.path().join("store/system-v2");
    fs::create_dir_all(&store_v1).unwrap();
    fs::create_dir_all(&store_v2).unwrap();

    let link1 = profiles.join("system-1-link");
    let link2 = profiles.join("system-2-link");
    symlink(&store_v1, &link1).unwrap();
    symlink(&store_v2, &link2).unwrap();
    let profile = profiles.join("system");
    symlink(&link2, &profile).unwrap();

    let current = dir.path().join("current-system");
    symlink(&store_v2, &current).unwrap();

    let paths = SystemPaths {
        current_system: current,
        system_profile: profile,
        ..base_paths(dir.path())
    };

    let set = generations(&paths, TargetKind::Nixos).unwrap();
    let mut numbers: Vec<u32> = set.generations.iter().map(|g| g.number).collect();
    numbers.sort_unstable();
    assert_eq!(numbers, vec![1, 2]);
    assert!(set.generations.iter().all(|g| g.created.is_some()));

    let v2_canonical = fs::canonicalize(&store_v2)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert!(
        set.protected.contains(&v2_canonical),
        "the profile's own toplevel is protected"
    );
}

#[test]
fn generations_reports_an_error_for_an_unreadable_profile_directory() {
    let dir = tempdir().unwrap();
    let profiles = dir.path().join("profiles");
    fs::create_dir_all(&profiles).unwrap();
    let mut permissions = fs::metadata(&profiles).unwrap().permissions();
    permissions.set_mode(0o000);
    fs::set_permissions(&profiles, permissions.clone()).unwrap();

    let blocked = fs::read_dir(&profiles).is_err();
    let paths = SystemPaths {
        system_profile: profiles.join("system"),
        ..base_paths(dir.path())
    };
    let result = generations(&paths, TargetKind::Nixos);

    permissions.set_mode(0o755);
    fs::set_permissions(&profiles, permissions).unwrap();

    if blocked {
        assert!(result.is_err());
    }
}

#[test]
fn restart_required_is_false_without_a_booted_system() {
    let dir = tempdir().unwrap();
    let paths = base_paths(dir.path());
    assert!(!restart_required(&paths));
}

#[test]
fn restart_required_compares_kernel_initrd_and_kernel_modules() {
    let dir = tempdir().unwrap();
    let current = dir.path().join("current-system");
    let booted = dir.path().join("booted-system");
    fs::create_dir_all(&current).unwrap();
    fs::create_dir_all(&booted).unwrap();
    let kernel_a = dir.path().join("kernel-a");
    let kernel_b = dir.path().join("kernel-b");
    fs::write(&kernel_a, b"a").unwrap();
    fs::write(&kernel_b, b"b").unwrap();
    for component in ["kernel", "initrd", "kernel-modules"] {
        symlink(&kernel_a, current.join(component)).unwrap();
        symlink(&kernel_a, booted.join(component)).unwrap();
    }
    let paths = SystemPaths {
        current_system: current.clone(),
        booted_system: booted,
        ..base_paths(dir.path())
    };
    assert!(!restart_required(&paths));

    fs::remove_file(current.join("kernel")).unwrap();
    symlink(&kernel_b, current.join("kernel")).unwrap();
    assert!(restart_required(&paths));
}

#[test]
fn needs_restart_is_false_without_a_booted_system() {
    let dir = tempdir().unwrap();
    let paths = base_paths(dir.path());
    let toplevel = paths.current_system.clone();
    assert!(!needs_restart(&paths, &toplevel));
}

#[test]
fn needs_restart_compares_kernel_initrd_and_kernel_modules() {
    let dir = tempdir().unwrap();
    let toplevel = dir.path().join("toplevel");
    let booted = dir.path().join("booted-system");
    fs::create_dir_all(&toplevel).unwrap();
    fs::create_dir_all(&booted).unwrap();
    let kernel_a = dir.path().join("kernel-a");
    let kernel_b = dir.path().join("kernel-b");
    fs::write(&kernel_a, b"a").unwrap();
    fs::write(&kernel_b, b"b").unwrap();
    for component in ["kernel", "initrd", "kernel-modules"] {
        symlink(&kernel_a, toplevel.join(component)).unwrap();
        symlink(&kernel_a, booted.join(component)).unwrap();
    }
    let paths = SystemPaths {
        booted_system: booted,
        ..base_paths(dir.path())
    };
    assert!(!needs_restart(&paths, &toplevel));

    fs::remove_file(toplevel.join("kernel")).unwrap();
    symlink(&kernel_b, toplevel.join("kernel")).unwrap();
    assert!(needs_restart(&paths, &toplevel));
}

#[test]
fn built_at_reads_the_generation_links_own_mtime() {
    let dir = tempdir().unwrap();
    let profiles = dir.path().join("profiles");
    fs::create_dir_all(&profiles).unwrap();
    let store_v1 = dir.path().join("store/system-v1");
    fs::create_dir_all(&store_v1).unwrap();
    let generation_link = profiles.join("system-1-link");
    symlink(&store_v1, &generation_link).unwrap();
    let profile = profiles.join("system");
    symlink(&generation_link, &profile).unwrap();

    let paths = SystemPaths {
        system_profile: profile,
        ..base_paths(dir.path())
    };
    let timestamp = built_at(&paths, TargetKind::Nixos).unwrap();
    let expected = fs::symlink_metadata(&generation_link)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    assert_eq!(timestamp, expected);
}

#[test]
fn built_at_is_none_without_a_profile() {
    let dir = tempdir().unwrap();
    let paths = base_paths(dir.path());
    assert_eq!(built_at(&paths, TargetKind::Nixos), None);
}

fn canonical(path: &Path) -> String {
    fs::canonicalize(path)
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

#[test]
fn profile_toplevel_resolves_the_nixos_and_home_manager_profiles() {
    let dir = tempdir().unwrap();
    let system_store = dir.path().join("store/system");
    let home_store = dir.path().join("store/home");
    fs::create_dir_all(&system_store).unwrap();
    fs::create_dir_all(&home_store).unwrap();
    let system_profile = dir.path().join("profiles/system");
    let home_profile = dir.path().join("profiles/home-manager");
    fs::create_dir_all(system_profile.parent().unwrap()).unwrap();
    symlink(&system_store, &system_profile).unwrap();
    symlink(&home_store, &home_profile).unwrap();

    let paths = SystemPaths {
        system_profile,
        home_profile,
        ..base_paths(dir.path())
    };

    assert_eq!(
        profile_toplevel(&paths, TargetKind::Nixos),
        Some(canonical(&system_store))
    );
    assert_eq!(
        profile_toplevel(&paths, TargetKind::HomeManager),
        Some(canonical(&home_store))
    );
}

#[test]
fn profile_toplevel_is_none_for_a_missing_profile() {
    let dir = tempdir().unwrap();
    let paths = base_paths(dir.path());
    assert_eq!(profile_toplevel(&paths, TargetKind::Nixos), None);
}

// ---------------------------------------------------------------------
// running_system: the configurationRevision decision tree.
// ---------------------------------------------------------------------

fn make_nixos_toplevel(dir: &Path, name: &str, version_output: Option<&str>) -> PathBuf {
    let toplevel = dir.join(name);
    let bin = toplevel.join("sw/bin");
    fs::create_dir_all(&bin).unwrap();
    let script = match version_output {
        Some(json) => format!("#!/bin/sh\necho '{json}'\n"),
        None => "#!/bin/sh\nexit 1\n".to_string(),
    };
    write_script(&bin, "nixos-version", &script);
    toplevel
}

#[test]
fn running_system_uses_a_clean_configuration_revision() {
    let dir = tempdir().unwrap();
    let revision = "a".repeat(40);
    let toplevel = make_nixos_toplevel(
        dir.path(),
        "system-clean",
        Some(&format!(r#"{{"configurationRevision":"{revision}"}}"#)),
    );
    let current = dir.path().join("current-system");
    symlink(&toplevel, &current).unwrap();
    let paths = SystemPaths {
        current_system: current,
        ..base_paths(dir.path())
    };

    let running = running_system(&paths, TargetKind::Nixos, &[]).unwrap();
    assert_eq!(running.revision.as_deref(), Some(revision.as_str()));
    assert!(!running.dirty);
}

#[test]
fn running_system_uses_the_dirty_revision_without_a_matching_activation() {
    let dir = tempdir().unwrap();
    let revision = "b".repeat(40);
    let toplevel = make_nixos_toplevel(
        dir.path(),
        "system-dirty",
        Some(&format!(
            r#"{{"configurationRevision":"{revision}-dirty"}}"#
        )),
    );
    let current = dir.path().join("current-system");
    symlink(&toplevel, &current).unwrap();
    let paths = SystemPaths {
        current_system: current,
        ..base_paths(dir.path())
    };

    let running = running_system(&paths, TargetKind::Nixos, &[]).unwrap();
    assert_eq!(running.revision.as_deref(), Some(revision.as_str()));
    assert!(running.dirty);
}

#[test]
fn running_system_prefers_a_matching_activation_over_the_dirty_revision() {
    let dir = tempdir().unwrap();
    let revision = "c".repeat(40);
    let toplevel = make_nixos_toplevel(
        dir.path(),
        "system-dirty-known",
        Some(&format!(
            r#"{{"configurationRevision":"{revision}-dirty"}}"#
        )),
    );
    let current = dir.path().join("current-system");
    symlink(&toplevel, &current).unwrap();
    let paths = SystemPaths {
        current_system: current,
        ..base_paths(dir.path())
    };

    let canonical_toplevel = fs::canonicalize(&toplevel)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let known_revision = "d".repeat(40);
    let activations = vec![ActivationRecord {
        toplevel: canonical_toplevel,
        revision: known_revision.clone(),
        tree: None,
    }];

    let running = running_system(&paths, TargetKind::Nixos, &activations).unwrap();
    assert_eq!(running.revision, Some(known_revision));
    assert!(!running.dirty);
}

#[test]
fn running_system_uses_the_newest_matching_activation() {
    let dir = tempdir().unwrap();
    let revision = "e".repeat(40);
    let toplevel = make_nixos_toplevel(
        dir.path(),
        "system-dirty-multi",
        Some(&format!(
            r#"{{"configurationRevision":"{revision}-dirty"}}"#
        )),
    );
    let current = dir.path().join("current-system");
    symlink(&toplevel, &current).unwrap();
    let paths = SystemPaths {
        current_system: current,
        ..base_paths(dir.path())
    };

    let canonical_toplevel = fs::canonicalize(&toplevel)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let oldest_revision = "f".repeat(40);
    let newest_revision = "1".repeat(40);
    let activations = vec![
        ActivationRecord {
            toplevel: canonical_toplevel.clone(),
            revision: oldest_revision,
            tree: None,
        },
        ActivationRecord {
            toplevel: canonical_toplevel,
            revision: newest_revision.clone(),
            tree: None,
        },
    ];

    let running = running_system(&paths, TargetKind::Nixos, &activations).unwrap();
    assert_eq!(running.revision, Some(newest_revision));
    assert!(!running.dirty);
}

#[test]
fn running_system_is_unknown_without_a_revision_or_a_matching_activation() {
    let dir = tempdir().unwrap();
    let toplevel = make_nixos_toplevel(dir.path(), "system-unknown", None);
    let current = dir.path().join("current-system");
    symlink(&toplevel, &current).unwrap();
    let paths = SystemPaths {
        current_system: current,
        ..base_paths(dir.path())
    };

    let running = running_system(&paths, TargetKind::Nixos, &[]).unwrap();
    assert_eq!(running.revision, None);
    assert!(!running.dirty);
}

// ---------------------------------------------------------------------
// configurations, source_path, in_closure and out_path, each with a
// succeeding and a failing fake `nix`.
// ---------------------------------------------------------------------

#[test]
fn configurations_lists_the_attribute_names() {
    let dir = tempdir().unwrap();
    let nix = write_script(
        dir.path(),
        "nix",
        "#!/bin/sh\necho '[\"host-a\",\"host-b\"]'\n",
    );
    let names = configurations(&tools(nix), "path:/flake", TargetKind::Nixos).unwrap();
    assert_eq!(names, vec!["host-a".to_string(), "host-b".to_string()]);
}

#[test]
fn configurations_propagates_a_failing_nix() {
    let dir = tempdir().unwrap();
    let nix = write_script(
        dir.path(),
        "nix",
        "#!/bin/sh\necho 'error: evaluation failed' >&2\nexit 1\n",
    );
    let error = configurations(&tools(nix), "path:/flake", TargetKind::Nixos).unwrap_err();
    assert!(error.0.contains("evaluation failed"));
}

#[test]
fn source_path_reads_the_metadata_path_field() {
    let dir = tempdir().unwrap();
    let nix = write_script(
        dir.path(),
        "nix",
        "#!/bin/sh\necho '{\"path\":\"/nix/store/abc-source\"}'\n",
    );
    let path = source_path(&tools(nix), "path:/flake").unwrap();
    assert_eq!(path, "/nix/store/abc-source");
}

#[test]
fn source_path_propagates_a_failing_nix() {
    let dir = tempdir().unwrap();
    let nix = write_script(
        dir.path(),
        "nix",
        "#!/bin/sh\necho 'error: no such flake' >&2\nexit 1\n",
    );
    assert!(source_path(&tools(nix), "path:/flake").is_err());
}

#[test]
fn in_closure_reports_membership_for_each_path() {
    let dir = tempdir().unwrap();
    let nix = write_script(
        dir.path(),
        "nix",
        "#!/bin/sh\nprintf '%s\\n' /nix/store/a-one /nix/store/b-two\n",
    );
    let result = in_closure(
        &tools(nix),
        "/nix/store/toplevel",
        &[
            "/nix/store/a-one".to_string(),
            "/nix/store/missing".to_string(),
        ],
    )
    .unwrap();
    assert_eq!(result, vec![true, false]);
}

#[test]
fn in_closure_propagates_a_failing_nix() {
    let dir = tempdir().unwrap();
    let nix = write_script(
        dir.path(),
        "nix",
        "#!/bin/sh\necho 'error: path not valid' >&2\nexit 1\n",
    );
    assert!(
        in_closure(
            &tools(nix),
            "/nix/store/toplevel",
            &["/nix/store/a".to_string()]
        )
        .is_err()
    );
}

#[test]
fn out_path_evaluates_without_building() {
    let dir = tempdir().unwrap();
    let nix = write_script(
        dir.path(),
        "nix",
        "#!/bin/sh\nprintf '/nix/store/evaluated-only'\n",
    );
    let path = out_path(&tools(nix), "flake#installable").unwrap();
    assert_eq!(path, "/nix/store/evaluated-only");
}

#[test]
fn out_path_propagates_a_failing_nix() {
    let dir = tempdir().unwrap();
    let nix = write_script(
        dir.path(),
        "nix",
        "#!/bin/sh\necho 'error: cannot evaluate' >&2\nexit 1\n",
    );
    assert!(out_path(&tools(nix), "flake#installable").is_err());
}
