use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use flake_updater_contracts::config::{Config, Selection, TargetKind, Ui};
use flake_updater_contracts::state::{SetupError, SetupOutcome};
use flake_updater_git::Repository;
use flake_updater_nix::NixTools;
use flake_updater_setup::{Places, default_names, find_folders, identify, inspect};
use tempfile::TempDir;

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .status()
        .expect("git runs");
    assert!(status.success(), "git {args:?} failed in {dir:?}");
}

fn write_executable(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, body).unwrap();
    let mut perms = fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).unwrap();
    path
}

/// A fake `nix` that answers `nix eval ... --apply builtins.attrNames` with a
/// fixed JSON array, per "Configuration" in "Checking the choice". Anything
/// else fails, so a test that expects no nix call notices immediately.
fn fake_nix_names(dir: &Path, names: &[&str]) -> PathBuf {
    let joined: String = names
        .iter()
        .map(|n| format!("\"{n}\""))
        .collect::<Vec<_>>()
        .join(",");
    let script = format!(
        "#!/bin/sh\ncase \"$*\" in\n  *attrNames*) echo '[{joined}]'; exit 0 ;;\n  *) exit 1 ;;\nesac\n"
    );
    write_executable(dir, "nix", &script)
}

fn fake_nix_failing(dir: &Path, last_line: &str) -> PathBuf {
    // Written to a file rather than embedded in the shell script, so
    // `last_line` never has to survive shell quoting.
    let message = dir.join("nix-failure-message.txt");
    fs::write(&message, format!("evaluating flake.nix\n{last_line}\n")).unwrap();
    let script = format!("#!/bin/sh\ncat {} >&2\nexit 1\n", message.display());
    write_executable(dir, "nix", &script)
}

fn flake_nix(attr: &str, names: &[&str]) -> String {
    let entries: String = names
        .iter()
        .map(|name| format!("    \"{name}\" = {{}};\n"))
        .collect();
    format!("{{\n  outputs = _: {{\n  {attr} = {{\n{entries}  }};\n  }};\n}}\n")
}

fn base_config(kind: TargetKind) -> Config {
    Config {
        kind,
        configuration: None,
        host_name: None,
        remote: None,
        branch: None,
        checkout: None,
        flake_dir: None,
        interval_minutes: 240,
        ui: Ui::Auto,
        keep_generations: 3,
        review_updates: true,
    }
}

fn places_with_home(home: &Path) -> Places {
    Places {
        home: home.to_path_buf(),
        etc_nixos: home.join("does-not-exist-etc-nixos"),
    }
}

fn make_repo_with_flake(dir: &Path, attr: &str, names: &[&str]) {
    fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "--quiet"]);
    fs::write(dir.join("flake.nix"), flake_nix(attr, names)).unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "--quiet", "-m", "init"]);
}

/// A bare "remote" plus a checkout cloned from it, with `flake.nix` committed
/// on `branch` and pushed. `attr` is `nixosConfigurations` or
/// `homeConfigurations`.
struct Project {
    checkout: PathBuf,
}

fn make_project(root: &Path, branch: &str, attr: &str, names: &[&str]) -> Project {
    let remote = root.join("remote.git");
    fs::create_dir_all(&remote).unwrap();
    git(
        &remote,
        &["init", "--bare", "--quiet", "--initial-branch", branch],
    );

    git(
        root,
        &["clone", "--quiet", remote.to_str().unwrap(), "checkout"],
    );
    let checkout = root.join("checkout");
    git(&checkout, &["checkout", "--quiet", "-b", branch]);
    fs::write(checkout.join("flake.nix"), flake_nix(attr, names)).unwrap();
    git(&checkout, &["add", "."]);
    git(&checkout, &["commit", "--quiet", "-m", "init"]);
    git(&checkout, &["push", "--quiet", "-u", "origin", branch]);

    Project { checkout }
}

/// `make_project` clones an empty remote, for which git records no
/// `refs/remotes/origin/HEAD`; here the remote has `branch` before the clone.
fn make_project_with_recorded_head(
    root: &Path,
    branch: &str,
    attr: &str,
    names: &[&str],
) -> Project {
    let remote = root.join("remote.git");
    fs::create_dir_all(&remote).unwrap();
    git(
        &remote,
        &["init", "--bare", "--quiet", "--initial-branch", branch],
    );

    let seed = root.join("seed");
    fs::create_dir_all(&seed).unwrap();
    git(&seed, &["init", "--quiet", "-b", branch]);
    fs::write(seed.join("flake.nix"), flake_nix(attr, names)).unwrap();
    git(&seed, &["add", "."]);
    git(&seed, &["commit", "--quiet", "-m", "init"]);
    git(
        &seed,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    git(&seed, &["push", "--quiet", "-u", "origin", branch]);

    git(
        root,
        &["clone", "--quiet", remote.to_str().unwrap(), "checkout"],
    );
    let checkout = root.join("checkout");

    Project { checkout }
}

mod search {
    use super::*;

    #[test]
    fn default_names_uses_host_name_for_nixos() {
        let mut config = base_config(TargetKind::Nixos);
        config.host_name = Some("laptop".to_string());
        assert_eq!(default_names(&config), vec!["laptop".to_string()]);
    }

    #[test]
    fn default_names_offers_user_at_host_then_user_for_home_manager() {
        let config = base_config(TargetKind::HomeManager);
        let names = default_names(&config);
        assert_eq!(names.len(), 2);
        assert!(names[0].contains('@'));
        assert!(!names[1].contains('@'));
    }

    #[test]
    fn finds_a_fixed_place() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let dotfiles = home.join("dotfiles");
        make_repo_with_flake(&dotfiles, "nixosConfigurations", &["laptop"]);

        let found = find_folders(&places_with_home(&home), TargetKind::Nixos, &[]);
        let canonical = fs::canonicalize(&dotfiles)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(found.contains(&canonical), "{found:?}");
    }

    #[test]
    fn finds_a_repository_below_home_at_depth_two() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let repo = home.join("Sources").join("dotfiles");
        make_repo_with_flake(&repo, "nixosConfigurations", &["laptop"]);

        let found = find_folders(&places_with_home(&home), TargetKind::Nixos, &[]);
        let canonical = fs::canonicalize(&repo)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(found.contains(&canonical), "{found:?}");
    }

    #[test]
    fn a_symlinked_fixed_place_is_listed_once() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let real = tmp.path().join("real-nixos");
        make_repo_with_flake(&real, "nixosConfigurations", &["laptop"]);
        let link = tmp.path().join("etc-nixos-link");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        let places = Places {
            home: home.clone(),
            etc_nixos: link,
        };
        let found = find_folders(&places, TargetKind::Nixos, &[]);
        let canonical = fs::canonicalize(&real)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            found.iter().filter(|p| **p == canonical).count(),
            1,
            "{found:?}"
        );
    }

    #[test]
    fn hidden_folders_and_node_modules_are_skipped() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        make_repo_with_flake(
            &home.join(".hidden").join("repo"),
            "nixosConfigurations",
            &["laptop"],
        );
        make_repo_with_flake(
            &home.join("node_modules").join("repo"),
            "nixosConfigurations",
            &["laptop"],
        );

        let found = find_folders(&places_with_home(&home), TargetKind::Nixos, &[]);
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn a_repository_without_configurations_is_skipped() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let repo = home.join("plain");
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "--quiet"]);
        fs::write(repo.join("flake.nix"), "{ outputs = _: {}; }").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "--quiet", "-m", "init"]);

        let found = find_folders(&places_with_home(&home), TargetKind::Nixos, &[]);
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn stops_at_the_folder_limit() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        for i in 0..12 {
            make_repo_with_flake(
                &home.join(format!("repo-{i}")),
                "nixosConfigurations",
                &["laptop"],
            );
        }

        let found = find_folders(&places_with_home(&home), TargetKind::Nixos, &[]);
        assert_eq!(found.len(), 8, "{found:?}");
    }
}

mod check {
    use super::*;

    fn tools_pointing_at(path: PathBuf) -> NixTools {
        NixTools {
            nix: path,
            env: Vec::new(),
        }
    }

    fn state_dir(tmp: &Path) -> PathBuf {
        let dir = tmp.join("state");
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_missing_folder_is_invalid() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let missing = home.join("missing").to_string_lossy().into_owned();
        let config = base_config(TargetKind::Nixos);
        let tools = tools_pointing_at(PathBuf::from("/nonexistent-nix"));

        let result = inspect(
            &tools,
            &state_dir(tmp.path()),
            &places_with_home(&home),
            &config,
            &missing,
            "",
        );
        assert_eq!(
            result,
            Err(SetupError::Invalid(format!("{missing} is not a folder.")))
        );
    }

    #[test]
    fn a_folder_without_git_is_invalid() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let folder = home.join("plain");
        fs::create_dir_all(&folder).unwrap();
        let display = folder.to_string_lossy().into_owned();
        let config = base_config(TargetKind::Nixos);
        let tools = tools_pointing_at(PathBuf::from("/nonexistent-nix"));

        let result = inspect(
            &tools,
            &state_dir(tmp.path()),
            &places_with_home(&home),
            &config,
            &display,
            "",
        );
        assert_eq!(
            result,
            Err(SetupError::Invalid(format!(
                "{display} is not a git repository."
            )))
        );
    }

    #[test]
    fn a_checkout_without_a_committed_flake_nix_is_invalid() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let folder = home.join("repo");
        fs::create_dir_all(&folder).unwrap();
        git(&folder, &["init", "--quiet"]);
        fs::write(folder.join("readme.txt"), "hi").unwrap();
        git(&folder, &["add", "."]);
        git(&folder, &["commit", "--quiet", "-m", "init"]);
        let display = folder.to_string_lossy().into_owned();
        let config = base_config(TargetKind::Nixos);
        let tools = tools_pointing_at(PathBuf::from("/nonexistent-nix"));

        let result = inspect(
            &tools,
            &state_dir(tmp.path()),
            &places_with_home(&home),
            &config,
            &display,
            "",
        );
        assert_eq!(
            result,
            Err(SetupError::Invalid(format!(
                "{display} has no committed flake.nix."
            )))
        );
    }

    #[test]
    fn a_checkout_with_no_remote_is_invalid() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let folder = home.join("repo");
        fs::create_dir_all(&folder).unwrap();
        git(&folder, &["init", "--quiet"]);
        fs::write(
            folder.join("flake.nix"),
            flake_nix("nixosConfigurations", &["laptop"]),
        )
        .unwrap();
        git(&folder, &["add", "."]);
        git(&folder, &["commit", "--quiet", "-m", "init"]);
        let display = folder.to_string_lossy().into_owned();
        let config = base_config(TargetKind::Nixos);
        let tools = tools_pointing_at(PathBuf::from("/nonexistent-nix"));

        let result = inspect(
            &tools,
            &state_dir(tmp.path()),
            &places_with_home(&home),
            &config,
            &display,
            "",
        );
        assert_eq!(
            result,
            Err(SetupError::Invalid(
                "This repository has no remote, so there is nothing to compare with.".to_string()
            ))
        );
    }

    #[test]
    fn a_branch_option_missing_on_the_remote_is_invalid() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project = make_project(&home, "main", "nixosConfigurations", &["laptop"]);
        let display = project.checkout.to_string_lossy().into_owned();
        let mut config = base_config(TargetKind::Nixos);
        config.branch = Some("ghost-branch".to_string());
        let tools = tools_pointing_at(PathBuf::from("/nonexistent-nix"));

        let result = inspect(
            &tools,
            &state_dir(tmp.path()),
            &places_with_home(&home),
            &config,
            &display,
            "",
        );
        assert_eq!(
            result,
            Err(SetupError::Invalid(
                "The remote has no branch ghost-branch.".to_string()
            ))
        );
    }

    #[test]
    fn an_unreachable_remote_is_offline() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project = make_project(&home, "main", "nixosConfigurations", &["laptop"]);
        git(
            &project.checkout,
            &[
                "remote",
                "set-url",
                "origin",
                "/nonexistent/broken-remote.git",
            ],
        );
        let display = project.checkout.to_string_lossy().into_owned();
        let config = base_config(TargetKind::Nixos);
        let tools = tools_pointing_at(PathBuf::from("/nonexistent-nix"));

        let result = inspect(
            &tools,
            &state_dir(tmp.path()),
            &places_with_home(&home),
            &config,
            &display,
            "",
        );
        match result {
            Err(SetupError::Offline(message)) => {
                assert!(message.starts_with("The remote could not be reached."))
            }
            other => panic!("expected Offline, got {other:?}"),
        }
    }

    #[test]
    fn a_flake_without_configurations_is_invalid() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project = make_project(&home, "main", "nixosConfigurations", &["laptop"]);
        let display = project.checkout.to_string_lossy().into_owned();
        let config = base_config(TargetKind::Nixos);
        let tools = tools_pointing_at(fake_nix_names(tmp.path(), &[]));

        let result = inspect(
            &tools,
            &state_dir(tmp.path()),
            &places_with_home(&home),
            &config,
            &display,
            "",
        );
        assert_eq!(
            result,
            Err(SetupError::Invalid(
                "This flake has no NixOS configurations.".to_string()
            ))
        );
    }

    #[test]
    fn a_home_manager_flake_without_configurations_is_invalid() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project = make_project(&home, "main", "homeConfigurations", &["laptop"]);
        let display = project.checkout.to_string_lossy().into_owned();
        let config = base_config(TargetKind::HomeManager);
        let tools = tools_pointing_at(fake_nix_names(tmp.path(), &[]));

        let result = inspect(
            &tools,
            &state_dir(tmp.path()),
            &places_with_home(&home),
            &config,
            &display,
            "",
        );
        assert_eq!(
            result,
            Err(SetupError::Invalid(
                "This flake has no Home Manager configurations.".to_string()
            ))
        );
    }

    #[test]
    fn a_failed_evaluation_is_invalid_with_the_last_line() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project = make_project(&home, "main", "nixosConfigurations", &["laptop"]);
        let display = project.checkout.to_string_lossy().into_owned();
        let config = base_config(TargetKind::Nixos);
        let tools = tools_pointing_at(fake_nix_failing(
            tmp.path(),
            "error: attribute 'foo' missing",
        ));

        let result = inspect(
            &tools,
            &state_dir(tmp.path()),
            &places_with_home(&home),
            &config,
            &display,
            "",
        );
        assert_eq!(
            result,
            Err(SetupError::Invalid(
                "The flake could not be read.\nerror: attribute 'foo' missing".to_string()
            ))
        );
    }

    #[test]
    fn a_subfolder_without_a_committed_flake_nix_at_that_location_is_invalid() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project = make_project(&home, "main", "nixosConfigurations", &["laptop"]);
        let sub = project.checkout.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let display = sub.to_string_lossy().into_owned();
        let config = base_config(TargetKind::Nixos);
        let tools = tools_pointing_at(PathBuf::from("/nonexistent-nix"));

        let result = inspect(
            &tools,
            &state_dir(tmp.path()),
            &places_with_home(&home),
            &config,
            &display,
            "",
        );
        assert_eq!(
            result,
            Err(SetupError::Invalid(format!(
                "{display} has no committed flake.nix."
            )))
        );
    }

    #[test]
    fn a_subfolder_with_flake_nix_derives_flake_dir_and_the_checkout_root() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project = make_project(&home, "main", "nixosConfigurations", &["other"]);
        let sub = project.checkout.join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(
            sub.join("flake.nix"),
            flake_nix("nixosConfigurations", &["sub-host"]),
        )
        .unwrap();
        git(&project.checkout, &["add", "."]);
        git(&project.checkout, &["commit", "--quiet", "-m", "sub"]);
        git(&project.checkout, &["push", "--quiet"]);
        let display = sub.to_string_lossy().into_owned();
        let mut config = base_config(TargetKind::Nixos);
        config.host_name = Some("sub-host".to_string());
        let tools = tools_pointing_at(fake_nix_names(tmp.path(), &["sub-host"]));

        let outcome = inspect(
            &tools,
            &state_dir(tmp.path()),
            &places_with_home(&home),
            &config,
            &display,
            "",
        )
        .unwrap();
        match outcome {
            SetupOutcome::Ready(selection) => {
                assert_eq!(selection.flake_dir, Some("sub".to_string()));
                assert_eq!(selection.branch, "main");
                assert_eq!(selection.configuration, "sub-host");
                let checkout = selection.checkout.expect("checkout mode");
                assert_eq!(
                    fs::canonicalize(&checkout).unwrap(),
                    fs::canonicalize(&project.checkout).unwrap()
                );
            }
            other => panic!("expected Ready, got {other:?}"),
        }
    }

    #[test]
    fn a_detached_head_falls_back_to_the_remotes_default_branch() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project = make_project(&home, "main", "nixosConfigurations", &["my-host"]);
        git(
            &project.checkout,
            &["checkout", "--quiet", "--detach", "HEAD"],
        );
        let display = project.checkout.to_string_lossy().into_owned();
        let mut config = base_config(TargetKind::Nixos);
        config.host_name = Some("my-host".to_string());
        let tools = tools_pointing_at(fake_nix_names(tmp.path(), &["my-host"]));

        let outcome = inspect(
            &tools,
            &state_dir(tmp.path()),
            &places_with_home(&home),
            &config,
            &display,
            "",
        )
        .unwrap();
        match outcome {
            SetupOutcome::Ready(selection) => assert_eq!(selection.branch, "main"),
            other => panic!("expected Ready, got {other:?}"),
        }
    }

    #[test]
    fn a_local_branch_without_an_upstream_falls_back_to_the_remotes_default_branch() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project = make_project(&home, "main", "nixosConfigurations", &["my-host"]);
        git(&project.checkout, &["checkout", "--quiet", "-b", "feature"]);
        let display = project.checkout.to_string_lossy().into_owned();
        let mut config = base_config(TargetKind::Nixos);
        config.host_name = Some("my-host".to_string());
        let tools = tools_pointing_at(fake_nix_names(tmp.path(), &["my-host"]));

        let outcome = inspect(
            &tools,
            &state_dir(tmp.path()),
            &places_with_home(&home),
            &config,
            &display,
            "",
        )
        .unwrap();
        match outcome {
            SetupOutcome::Ready(selection) => assert_eq!(selection.branch, "main"),
            other => panic!("expected Ready, got {other:?}"),
        }
    }

    #[test]
    fn a_missing_host_name_with_one_configuration_asks() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project = make_project(&home, "main", "nixosConfigurations", &["fixture-only-name"]);
        let display = project.checkout.to_string_lossy().into_owned();
        let config = base_config(TargetKind::Nixos);
        let tools = tools_pointing_at(fake_nix_names(tmp.path(), &["fixture-only-name"]));

        let outcome = inspect(
            &tools,
            &state_dir(tmp.path()),
            &places_with_home(&home),
            &config,
            &display,
            "",
        )
        .unwrap();
        match outcome {
            SetupOutcome::PickConfiguration { names, .. } => {
                assert_eq!(names, vec!["fixture-only-name".to_string()])
            }
            other => panic!("expected PickConfiguration, got {other:?}"),
        }
    }

    #[test]
    fn a_missing_host_name_with_several_configurations_asks() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project = make_project(
            &home,
            "main",
            "nixosConfigurations",
            &["fixture-a", "fixture-b"],
        );
        let display = project.checkout.to_string_lossy().into_owned();
        let config = base_config(TargetKind::Nixos);
        let tools = tools_pointing_at(fake_nix_names(tmp.path(), &["fixture-a", "fixture-b"]));

        let outcome = inspect(
            &tools,
            &state_dir(tmp.path()),
            &places_with_home(&home),
            &config,
            &display,
            "",
        )
        .unwrap();
        match outcome {
            SetupOutcome::PickConfiguration { names, .. } => {
                assert_eq!(
                    names,
                    vec!["fixture-a".to_string(), "fixture-b".to_string()]
                );
            }
            other => panic!("expected PickConfiguration, got {other:?}"),
        }
    }

    #[test]
    fn options_win_over_every_derived_value() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        // Stays checked out on `main` (tracked, so derivation alone would
        // pick it) while the `other` branch exists only on the remote, so a
        // match confirms the option -- not the derivation -- was used.
        let project = make_project(&home, "main", "nixosConfigurations", &["main-host"]);
        git(&project.checkout, &["branch", "other"]);
        git(&project.checkout, &["push", "--quiet", "origin", "other"]);
        let nested = project.checkout.join("nested");
        fs::create_dir_all(&nested).unwrap();
        fs::write(
            nested.join("flake.nix"),
            flake_nix("nixosConfigurations", &["nested-host"]),
        )
        .unwrap();
        git(&project.checkout, &["add", "."]);
        git(&project.checkout, &["commit", "--quiet", "-m", "nested"]);
        git(&project.checkout, &["push", "--quiet"]);

        let display = project.checkout.to_string_lossy().into_owned();
        let mut config = base_config(TargetKind::Nixos);
        config.branch = Some("other".to_string());
        config.flake_dir = Some("nested".to_string());
        config.configuration = Some("other-config".to_string());
        let tools = tools_pointing_at(fake_nix_names(tmp.path(), &["main-host", "other-config"]));

        let outcome = inspect(
            &tools,
            &state_dir(tmp.path()),
            &places_with_home(&home),
            &config,
            &display,
            "",
        )
        .unwrap();
        match outcome {
            SetupOutcome::Ready(selection) => {
                assert_eq!(selection.branch, "other");
                assert_eq!(selection.flake_dir, Some("nested".to_string()));
                assert_eq!(selection.configuration, "other-config");
            }
            other => panic!("expected Ready, got {other:?}"),
        }
    }

    #[test]
    fn with_every_option_fixed_no_nix_is_called() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project = make_project(&home, "main", "nixosConfigurations", &["my-host"]);
        let mut config = base_config(TargetKind::Nixos);
        config.checkout = Some(project.checkout.clone());
        config.branch = Some("main".to_string());
        config.configuration = Some("my-host".to_string());
        // A nix call here would turn this into an error, since the path never runs.
        let tools = tools_pointing_at(PathBuf::from("/nonexistent-nix"));

        let outcome = inspect(
            &tools,
            &state_dir(tmp.path()),
            &places_with_home(&home),
            &config,
            "",
            "",
        )
        .unwrap();
        match outcome {
            SetupOutcome::Ready(selection) => {
                assert_eq!(selection.branch, "main");
                assert_eq!(selection.configuration, "my-host");
                assert!(selection.preset);
            }
            other => panic!("expected Ready, got {other:?}"),
        }
    }

    #[test]
    fn a_remote_only_preset_with_everything_fixed_touches_neither_git_nor_nix() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let mut config = base_config(TargetKind::Nixos);
        config.remote = Some("/nonexistent/remote.git".to_string());
        config.branch = Some("main".to_string());
        config.configuration = Some("my-host".to_string());
        let tools = tools_pointing_at(PathBuf::from("/nonexistent-nix"));

        let outcome = inspect(
            &tools,
            &state_dir(tmp.path()),
            &places_with_home(&home),
            &config,
            "",
            "",
        )
        .unwrap();
        match outcome {
            SetupOutcome::Ready(selection) => {
                assert_eq!(selection.checkout, None);
                assert_eq!(
                    selection.remote,
                    Some("/nonexistent/remote.git".to_string())
                );
                assert_eq!(selection.branch, "main");
                assert_eq!(selection.configuration, "my-host");
            }
            other => panic!("expected Ready, got {other:?}"),
        }
    }

    #[test]
    fn a_caller_picked_name_wins_over_the_derived_one() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project = make_project(&home, "main", "nixosConfigurations", &["laptop", "server"]);
        let display = project.checkout.to_string_lossy().into_owned();
        let mut config = base_config(TargetKind::Nixos);
        config.host_name = Some("laptop".to_string());
        let tools = tools_pointing_at(fake_nix_names(tmp.path(), &["laptop", "server"]));

        let outcome = inspect(
            &tools,
            &state_dir(tmp.path()),
            &places_with_home(&home),
            &config,
            &display,
            "server",
        )
        .unwrap();
        match outcome {
            SetupOutcome::Ready(selection) => assert_eq!(selection.configuration, "server"),
            other => panic!("expected Ready, got {other:?}"),
        }
    }

    // The checkout can be behind the remote, so configuration names must be
    // read through the mirror (which has the tip's objects), never through
    // the checkout.
    #[test]
    fn reads_configuration_names_through_the_mirror_when_the_checkout_is_behind() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project = make_project(&home, "main", "nixosConfigurations", &["host-v1"]);

        // Advance the remote from a second clone, without touching the
        // checkout, so the checkout's HEAD lacks the new tip's objects.
        let remote = home.join("remote.git");
        git(
            &home,
            &["clone", "--quiet", remote.to_str().unwrap(), "advance"],
        );
        let advance = home.join("advance");
        fs::write(
            advance.join("flake.nix"),
            flake_nix("nixosConfigurations", &["host-v2"]),
        )
        .unwrap();
        git(&advance, &["add", "."]);
        git(&advance, &["commit", "--quiet", "-m", "advance"]);
        git(&advance, &["push", "--quiet"]);

        let display = project.checkout.to_string_lossy().into_owned();
        let mut config = base_config(TargetKind::Nixos);
        config.host_name = Some("host-v2".to_string());
        let state_dir = state_dir(tmp.path());
        let mirror_dir = state_dir.join("mirror");
        let checkout_dir = project.checkout.clone();

        // Fails if asked to read the checkout's path (the bug); succeeds
        // only for the mirror's path (the fix). `builtins.attrNames` comes
        // before the flake URL in argv, so it must be matched first.
        let script = format!(
            "#!/bin/sh\nargs=\"$*\"\ncase \"$args\" in\n  *{checkout}*) exit 1 ;;\n  *attrNames*{mirror}*) echo '[\"host-v2\"]'; exit 0 ;;\n  *) exit 1 ;;\nesac\n",
            checkout = checkout_dir.display(),
            mirror = mirror_dir.display(),
        );
        let tools = tools_pointing_at(write_executable(tmp.path(), "nix", &script));

        let outcome = inspect(
            &tools,
            &state_dir,
            &places_with_home(&home),
            &config,
            &display,
            "",
        )
        .unwrap();
        match outcome {
            SetupOutcome::Ready(selection) => assert_eq!(selection.configuration, "host-v2"),
            other => panic!("expected Ready, got {other:?}"),
        }
    }

    // Every git call must see `tools.env` (which carries SSH_AUTH_SOCK in
    // the daemon), not an empty environment. Proven without ssh or network
    // by injecting a remote URL through git's
    // GIT_CONFIG_COUNT/_KEY_n/_VALUE_n environment override, which only
    // takes effect if the environment reaches the git subprocess.
    #[test]
    fn tools_env_reaches_every_git_call_so_the_ssh_agent_socket_can_be_forwarded() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project = make_project(&home, "main", "nixosConfigurations", &["my-host"]);
        // Remove the checkout's own remote, so the only way to find it is
        // through the env-injected git config.
        git(&project.checkout, &["remote", "remove", "origin"]);
        let remote = home.join("remote.git");

        let display = project.checkout.to_string_lossy().into_owned();
        let mut config = base_config(TargetKind::Nixos);
        config.host_name = Some("my-host".to_string());
        let tools = NixTools {
            nix: fake_nix_names(tmp.path(), &["my-host"]),
            env: vec![
                ("GIT_CONFIG_COUNT".to_string(), "1".to_string()),
                (
                    "GIT_CONFIG_KEY_0".to_string(),
                    "remote.origin.url".to_string(),
                ),
                (
                    "GIT_CONFIG_VALUE_0".to_string(),
                    remote.to_string_lossy().into_owned(),
                ),
            ],
        };

        let outcome = inspect(
            &tools,
            &state_dir(tmp.path()),
            &places_with_home(&home),
            &config,
            &display,
            "",
        )
        .unwrap();
        match outcome {
            SetupOutcome::Ready(selection) => assert_eq!(selection.configuration, "my-host"),
            other => panic!("expected Ready, got {other:?}"),
        }
    }

    #[test]
    fn a_preset_checkout_is_ready_offline_without_nix() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project = make_project(&home, "main", "nixosConfigurations", &["my-host"]);
        git(
            &project.checkout,
            &[
                "remote",
                "set-url",
                "origin",
                "/nonexistent/broken-remote.git",
            ],
        );
        let mut config = base_config(TargetKind::Nixos);
        config.checkout = Some(project.checkout.clone());
        config.host_name = Some("my-host".to_string());
        let tools = tools_pointing_at(PathBuf::from("/nonexistent-nix"));

        let outcome = inspect(
            &tools,
            &state_dir(tmp.path()),
            &places_with_home(&home),
            &config,
            "",
            "",
        )
        .unwrap();
        match outcome {
            SetupOutcome::Ready(selection) => {
                assert_eq!(selection.branch, "main");
                assert_eq!(selection.configuration, "my-host");
            }
            other => panic!("expected Ready, got {other:?}"),
        }
    }

    #[test]
    fn a_preset_checkout_follows_the_recorded_default_branch() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project =
            make_project_with_recorded_head(&home, "main", "nixosConfigurations", &["my-host"]);
        git(&project.checkout, &["checkout", "--quiet", "-b", "feature"]);
        git(
            &project.checkout,
            &["push", "--quiet", "-u", "origin", "feature"],
        );
        let mut config = base_config(TargetKind::Nixos);
        config.checkout = Some(project.checkout.clone());
        config.host_name = Some("my-host".to_string());
        let tools = tools_pointing_at(PathBuf::from("/nonexistent-nix"));

        let outcome = inspect(
            &tools,
            &state_dir(tmp.path()),
            &places_with_home(&home),
            &config,
            "",
            "",
        )
        .unwrap();
        match outcome {
            SetupOutcome::Ready(selection) => assert_eq!(selection.branch, "main"),
            other => panic!("expected Ready, got {other:?}"),
        }
    }

    #[test]
    fn a_preset_checkout_without_a_recorded_branch_uses_the_tracked_one() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project = make_project(&home, "main", "nixosConfigurations", &["my-host"]);
        git(&project.checkout, &["checkout", "--quiet", "-b", "feature"]);
        git(
            &project.checkout,
            &["push", "--quiet", "-u", "origin", "feature"],
        );
        git(&project.checkout, &["remote", "set-head", "origin", "-d"]);
        let mut config = base_config(TargetKind::Nixos);
        config.checkout = Some(project.checkout.clone());
        config.host_name = Some("my-host".to_string());
        let tools = tools_pointing_at(PathBuf::from("/nonexistent-nix"));

        let outcome = inspect(
            &tools,
            &state_dir(tmp.path()),
            &places_with_home(&home),
            &config,
            "",
            "",
        )
        .unwrap();
        match outcome {
            SetupOutcome::Ready(selection) => assert_eq!(selection.branch, "feature"),
            other => panic!("expected Ready, got {other:?}"),
        }
    }

    #[test]
    fn a_preset_accepts_a_head_on_the_tracking_ref() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project =
            make_project_with_recorded_head(&home, "main", "nixosConfigurations", &["my-host"]);
        git(
            &project.checkout,
            &["symbolic-ref", "HEAD", "refs/remotes/origin/main"],
        );
        git(
            &project.checkout,
            &[
                "remote",
                "set-url",
                "origin",
                "/nonexistent/broken-remote.git",
            ],
        );
        let mut config = base_config(TargetKind::Nixos);
        config.checkout = Some(project.checkout.clone());
        config.host_name = Some("my-host".to_string());
        let tools = tools_pointing_at(PathBuf::from("/nonexistent-nix"));

        let outcome = inspect(
            &tools,
            &state_dir(tmp.path()),
            &places_with_home(&home),
            &config,
            "",
            "",
        )
        .unwrap();
        match outcome {
            SetupOutcome::Ready(selection) => {
                assert_eq!(selection.branch, "main");
                assert_eq!(selection.configuration, "my-host");
            }
            other => panic!("expected Ready, got {other:?}"),
        }
    }

    #[test]
    fn a_home_manager_preset_without_a_match_names_the_option() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project = make_project(
            &home,
            "main",
            "homeConfigurations",
            &["totally-different-name"],
        );
        let mut config = base_config(TargetKind::HomeManager);
        config.checkout = Some(project.checkout.clone());
        let expected_names = default_names(&config);
        let tools = tools_pointing_at(fake_nix_names(tmp.path(), &["totally-different-name"]));

        let result = inspect(
            &tools,
            &state_dir(tmp.path()),
            &places_with_home(&home),
            &config,
            "",
            "",
        );
        assert_eq!(
            result,
            Err(SetupError::Invalid(format!(
                "This flake has no configuration called {} or {}. Set services.flake-updater.settings.configuration to one of: totally-different-name.",
                expected_names[0], expected_names[1]
            )))
        );
    }
}

mod running_commit {
    use super::*;

    fn always_fails_tools(dir: &Path) -> NixTools {
        NixTools {
            nix: write_executable(dir, "nix", "#!/bin/sh\nexit 1\n"),
            env: Vec::new(),
        }
    }

    fn counting_tools(dir: &Path, log: &Path) -> NixTools {
        fs::create_dir_all(dir).unwrap();
        let script = format!("#!/bin/sh\necho called >> {}\nexit 1\n", log.display());
        NixTools {
            nix: write_executable(dir, "nix", &script),
            env: Vec::new(),
        }
    }

    fn checkout_selection(checkout: &Path) -> Selection {
        Selection {
            checkout: Some(checkout.to_path_buf()),
            remote: None,
            branch: "main".to_string(),
            flake_dir: None,
            configuration: "my-host".to_string(),
            preset: false,
        }
    }

    fn repository_for(tmp: &Path, checkout: &Path) -> Repository {
        let state_dir = tmp.join("state");
        fs::create_dir_all(&state_dir).unwrap();
        Repository::new(&state_dir, &checkout_selection(checkout), &[])
    }

    /// `nix flake metadata --json <flake_url>` carries `rev=<candidate>` in
    /// `flake_url`, so branching on that substring works regardless of the
    /// exact flags `source_path` and `out_path` pass alongside it.
    #[test]
    fn a_proof_by_source_tree_wins_even_when_the_newest_candidate_does_not_match() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project = make_project(&home, "main", "nixosConfigurations", &["my-host"]);
        git(
            &project.checkout,
            &["commit", "--allow-empty", "--quiet", "-m", "second"],
        );
        git(&project.checkout, &["push", "--quiet"]);

        let repository = repository_for(tmp.path(), &project.checkout);
        let candidates = repository.candidates(None).expect("candidates");
        assert!(
            candidates.len() >= 2,
            "need at least two candidates, got {candidates:?}"
        );
        let newest = candidates[0].clone();
        let older = candidates[1].clone();
        let toplevel = "/nix/store/running-toplevel";

        let script = format!(
            "#!/bin/sh\nargs=\"$*\"\ncase \"$args\" in\n  *flake*metadata*rev={newest}*) printf '{{\"path\":\"/nix/store/newest-source\"}}' ;;\n  *flake*metadata*rev={older}*) printf '{{\"path\":\"/nix/store/older-source\"}}' ;;\n  *path-info*{toplevel}*) printf '/nix/store/older-source\\n' ;;\n  *) exit 1 ;;\nesac\n"
        );
        let tools = NixTools {
            nix: write_executable(tmp.path(), "nix", &script),
            env: Vec::new(),
        };

        let selection = checkout_selection(&project.checkout);
        let (found, search) = identify(
            &tools,
            &repository,
            &selection,
            TargetKind::Nixos,
            toplevel,
            None,
            None,
        );
        assert_eq!(found, Some(older));
        assert_eq!(search.toplevel, toplevel);
        assert_eq!(search.newest, newest);
    }

    #[test]
    fn a_proof_by_result_wins_when_no_source_tree_matches() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project = make_project(&home, "main", "nixosConfigurations", &["my-host"]);
        let repository = repository_for(tmp.path(), &project.checkout);
        let candidates = repository.candidates(None).expect("candidates");
        let only = candidates[0].clone();
        let toplevel = "/nix/store/running-toplevel";

        // `out_path` reads `nix eval --raw`, i.e. plain text, not JSON.
        let script = format!(
            "#!/bin/sh\nargs=\"$*\"\ncase \"$args\" in\n  *flake*metadata*) exit 1 ;;\n  *rev={only}*) printf '{toplevel}' ;;\n  *) exit 1 ;;\nesac\n"
        );
        let tools = NixTools {
            nix: write_executable(tmp.path(), "nix", &script),
            env: Vec::new(),
        };

        let selection = checkout_selection(&project.checkout);
        let (found, _search) = identify(
            &tools,
            &repository,
            &selection,
            TargetKind::Nixos,
            toplevel,
            None,
            None,
        );
        assert_eq!(found, Some(only));
    }

    #[test]
    fn no_match_returns_none_without_failing() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project = make_project(&home, "main", "nixosConfigurations", &["my-host"]);
        let repository = repository_for(tmp.path(), &project.checkout);
        let toplevel = "/nix/store/running-toplevel";
        let script = format!(
            "#!/bin/sh\nargs=\"$*\"\ncase \"$args\" in\n  *flake*metadata*) printf '{{\"path\":\"/nix/store/unrelated\"}}' ;;\n  *path-info*{toplevel}*) printf '/nix/store/unrelated-but-not-this\\n' ;;\n  *) printf '/nix/store/some-other-result' ;;\nesac\n"
        );
        let tools = NixTools {
            nix: write_executable(tmp.path(), "nix", &script),
            env: Vec::new(),
        };

        let selection = checkout_selection(&project.checkout);
        let (found, search) = identify(
            &tools,
            &repository,
            &selection,
            TargetKind::Nixos,
            toplevel,
            None,
            None,
        );
        assert_eq!(found, None);
        assert_eq!(search.toplevel, toplevel);
    }

    #[test]
    fn errors_in_any_step_count_as_no_proof() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project = make_project(&home, "main", "nixosConfigurations", &["my-host"]);
        let repository = repository_for(tmp.path(), &project.checkout);
        let tools = always_fails_tools(tmp.path());

        let selection = checkout_selection(&project.checkout);
        let (found, _search) = identify(
            &tools,
            &repository,
            &selection,
            TargetKind::Nixos,
            "/nix/store/toplevel",
            None,
            None,
        );
        assert_eq!(found, None);
    }

    #[test]
    fn the_same_system_is_not_evaluated_twice() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project = make_project(&home, "main", "nixosConfigurations", &["my-host"]);
        let repository = repository_for(tmp.path(), &project.checkout);
        let toplevel = "/nix/store/running-toplevel";
        let selection = checkout_selection(&project.checkout);

        let baseline_log = tmp.path().join("baseline.log");
        let baseline_tools = counting_tools(&tmp.path().join("baseline"), &baseline_log);
        let (_, first_search) = identify(
            &baseline_tools,
            &repository,
            &selection,
            TargetKind::Nixos,
            toplevel,
            None,
            None,
        );
        let calls_without_history = fs::read_to_string(&baseline_log)
            .unwrap_or_default()
            .lines()
            .count();
        assert!(
            calls_without_history > 0,
            "expected the first search to call nix"
        );

        let repeat_log = tmp.path().join("repeat.log");
        let repeat_tools = counting_tools(&tmp.path().join("repeat"), &repeat_log);
        let (_, _second_search) = identify(
            &repeat_tools,
            &repository,
            &selection,
            TargetKind::Nixos,
            toplevel,
            None,
            Some(&first_search),
        );
        let calls_with_history = fs::read_to_string(&repeat_log)
            .unwrap_or_default()
            .lines()
            .count();
        assert_eq!(
            calls_with_history, 0,
            "a repeated search for the same system must call nix no times"
        );
    }
}
