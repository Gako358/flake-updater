use flake_updater_contracts::config::{Selection, TargetKind};
use flake_updater_contracts::generations::{Generation, GenerationSet};
use flake_updater_contracts::state::{
    CleanupRun, Operation, SetupState, State, StatusInfo, Target,
};
use flake_updater_contracts::status::{
    Action, Blocker, ButtonStyle, CleanupResult, Commit, Failure, FailureStage, Phase, Popup,
    Progress, Relation, Summary,
};

fn info(kind: TargetKind, preset: bool) -> StatusInfo {
    StatusInfo {
        version: "1.0.0".to_string(),
        kind,
        preset,
        name: "host".to_string(),
        keep_generations: 2,
        last_check_text: None,
    }
}

fn selection() -> Selection {
    Selection {
        checkout: None,
        remote: Some("https://example.invalid/flake.git".to_string()),
        branch: "main".to_string(),
        flake_dir: None,
        configuration: "host".to_string(),
        preset: false,
    }
}

fn commit(subject: &str) -> Commit {
    Commit {
        id: "abc123".to_string(),
        subject: subject.to_string(),
        author: "a".to_string(),
        time: 0,
    }
}

#[test]
fn idle_shows_the_follows_detail_and_last_check() {
    let state = State {
        phase: Phase::Idle,
        selection: Some(selection()),
        relation: Relation::UpToDate,
        ..Default::default()
    };
    let mut status_info = info(TargetKind::Nixos, false);
    status_info.last_check_text = Some("10:00".to_string());
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.title, "System is up to date");
    assert_eq!(status.view.message, "Last checked 10:00.");
    assert_eq!(
        status.view.details,
        vec!["Follows main in https://example.invalid/flake.git for host.".to_string()]
    );
    assert_eq!(status.view.buttons.len(), 2);
    assert_eq!(status.view.buttons[0].action, Action::Check);
    assert_eq!(status.view.buttons[1].action, Action::Setup);
}

#[test]
fn idle_with_preset_has_no_change_folder_button() {
    let state = State {
        phase: Phase::Idle,
        selection: Some(selection()),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, true);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.buttons.len(), 1);
    assert_eq!(status.view.buttons[0].action, Action::Check);
}

#[test]
fn idle_first_check_runs() {
    let state = State {
        phase: Phase::Idle,
        selection: Some(selection()),
        checking: true,
        last_check: None,
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.title, "Checking for updates");
    assert_eq!(
        status.view.message,
        "The first check can take a few minutes."
    );
    assert!(status.view.buttons.is_empty());
}

#[test]
fn idle_revision_unknown_offers_a_one_time_install() {
    let state = State {
        phase: Phase::Idle,
        selection: Some(selection()),
        relation: Relation::UnknownRevision,
        target: Some(Target {
            revision: "deadbeef".to_string(),
            commits: vec![],
            commits_total: 1,
        }),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.title, "Update detection is not ready yet");
    assert_eq!(status.view.buttons[0].action, Action::Update);
    assert_eq!(status.view.buttons[0].style, ButtonStyle::Primary);
}

#[test]
fn idle_shows_the_last_cleanup_detail() {
    let state = State {
        phase: Phase::Idle,
        selection: Some(selection()),
        last_cleanup: Some(CleanupResult {
            removed: 9,
            freed: Some("12.3 GiB".to_string()),
        }),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(
        status.view.details.last().unwrap(),
        "Removed 9 generations, freed 12.3 GiB."
    );
}

#[test]
fn idle_last_cleanup_detail_is_singular_for_one() {
    let result = CleanupResult {
        removed: 1,
        freed: None,
    };
    let state = State {
        phase: Phase::Idle,
        selection: Some(selection()),
        last_cleanup: Some(result),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.details.last().unwrap(), "Removed 1 generation.");
}

#[test]
fn idle_check_error_shows_the_error_and_last_check_detail() {
    let state = State {
        phase: Phase::Idle,
        selection: Some(selection()),
        last_check_error: Some("The remote could not be reached.".to_string()),
        ..Default::default()
    };
    let mut status_info = info(TargetKind::Nixos, false);
    status_info.last_check_text = Some("10:00".to_string());
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.title, "Could not check for updates");
    assert_eq!(status.view.message, "The remote could not be reached.");
    assert_eq!(
        status.view.details,
        vec![
            "Last checked 10:00.".to_string(),
            "Follows main in https://example.invalid/flake.git for host.".to_string(),
        ]
    );
}

#[test]
fn idle_behind_offers_update_now_when_a_target_exists() {
    let state = State {
        phase: Phase::Idle,
        selection: Some(selection()),
        relation: Relation::Behind,
        target: Some(Target {
            revision: "deadbeef".to_string(),
            commits: vec![],
            commits_total: 1,
        }),
        ..Default::default()
    };
    let mut status_info = info(TargetKind::Nixos, false);
    status_info.last_check_text = Some("10:00".to_string());
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.title, "System update available");
    assert_eq!(status.view.message, "Last checked 10:00.");
    assert_eq!(status.view.buttons.len(), 3);
    assert_eq!(status.view.buttons[0].action, Action::Update);
    assert_eq!(status.view.buttons[0].style, ButtonStyle::Primary);
    assert_eq!(status.view.buttons[1].action, Action::Check);
    assert_eq!(status.view.buttons[2].action, Action::Setup);
}

#[test]
fn idle_diverged_shows_the_divergence_message() {
    let state = State {
        phase: Phase::Idle,
        selection: Some(selection()),
        relation: Relation::Diverged,
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.title, "System differs from the remote");
    assert_eq!(
        status.view.message,
        "The running system has changes that are not on the remote."
    );
}

#[test]
fn idle_unchecked_shows_not_checked_yet() {
    let state = State {
        phase: Phase::Idle,
        selection: Some(selection()),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.title, "Not checked yet");
    assert_eq!(status.view.message, "");
}

#[test]
fn available_uses_plural_for_several_commits() {
    let state = State {
        phase: Phase::Available,
        selection: Some(selection()),
        target: Some(Target {
            revision: "deadbeef".to_string(),
            commits: vec![commit("one"), commit("two")],
            commits_total: 2,
        }),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.title, "System update available");
    assert_eq!(status.view.message, "2 new commits on main.");
    assert_eq!(
        status.view.details,
        vec!["one".to_string(), "two".to_string()]
    );
    assert_eq!(status.view.buttons[0].action, Action::Update);
    assert_eq!(status.view.buttons.len(), 4);
}

#[test]
fn available_uses_singular_for_one_commit() {
    let state = State {
        phase: Phase::Available,
        selection: Some(selection()),
        target: Some(Target {
            revision: "deadbeef".to_string(),
            commits: vec![commit("one")],
            commits_total: 1,
        }),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.message, "1 new commit on main.");
}

fn generations(numbers: &[u32]) -> GenerationSet {
    GenerationSet {
        generations: numbers
            .iter()
            .map(|n| Generation {
                number: *n,
                toplevel: format!("/nix/store/gen-{n}"),
            })
            .collect(),
        protected: vec![],
    }
}

#[test]
fn cleanup_offer_is_shown_when_generations_are_removable() {
    let state = State {
        phase: Phase::Available,
        selection: Some(selection()),
        target: Some(Target {
            revision: "deadbeef".to_string(),
            commits: vec![commit("one")],
            commits_total: 1,
        }),
        generations: Some(generations(&[1, 2, 3, 4, 5])),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    let cleanup = status.cleanup.expect("cleanup offer expected");
    assert_eq!(cleanup.total, 5);
    assert_eq!(cleanup.keep, 2);
    assert_eq!(cleanup.label, "Clean up first");
    assert!(
        cleanup
            .choices
            .iter()
            .any(|c| c.text == "Keep 2, remove 3 of 5 generations")
    );
    assert!(
        status
            .view
            .details
            .iter()
            .any(|d| d == "You have 5 generations.")
    );
}

#[test]
fn cleanup_offer_is_hidden_when_nothing_would_be_removed() {
    let state = State {
        phase: Phase::Available,
        selection: Some(selection()),
        target: Some(Target {
            revision: "deadbeef".to_string(),
            commits: vec![commit("one")],
            commits_total: 1,
        }),
        generations: Some(generations(&[1, 2])),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert!(status.cleanup.is_none());
    assert!(
        !status
            .view
            .details
            .iter()
            .any(|d| d.starts_with("You have"))
    );
}

#[test]
fn blocked_uncommitted_changes_is_plural() {
    let state = State {
        phase: Phase::Blocked,
        selection: Some(selection()),
        blocker: Some(Blocker::UncommittedChanges {
            count: 3,
            files: vec![],
        }),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.title, "Update is waiting for your checkout");
    assert_eq!(
        status.view.message,
        "The checkout has 3 uncommitted changes."
    );
    assert_eq!(status.view.buttons[0].action, Action::Check);
    assert_eq!(status.view.buttons.len(), 4);
}

#[test]
fn blocked_uncommitted_changes_is_singular() {
    let state = State {
        phase: Phase::Blocked,
        selection: Some(selection()),
        blocker: Some(Blocker::UncommittedChanges {
            count: 1,
            files: vec![],
        }),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(
        status.view.message,
        "The checkout has 1 uncommitted change."
    );
}

#[test]
fn cleaning_waits_for_password() {
    let state = State {
        phase: Phase::Cleaning,
        awaiting_password: true,
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.title, "Cleaning up");
    assert_eq!(status.view.message, "Waiting for your password");
    assert!(status.view.buttons.is_empty());
}

#[test]
fn cleaning_shows_the_current_step() {
    let state = State {
        phase: Phase::Cleaning,
        progress: Some(Progress {
            percent: 0,
            text: "Removing old generations".to_string(),
        }),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.title, "Cleaning up");
    assert_eq!(
        status.view.message,
        "Removing old generations You can close this window. The update continues."
    );
    assert!(status.view.buttons.is_empty());
}

#[test]
fn preparing_shows_progress_text() {
    let state = State {
        phase: Phase::Preparing,
        progress: Some(Progress {
            percent: 1,
            text: "Updating the checkout".to_string(),
        }),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.title, "Updating");
    assert_eq!(
        status.view.message,
        "Updating the checkout You can close this window. The update continues."
    );
    assert!(status.view.buttons.is_empty());
}

#[test]
fn building_has_a_cancel_button() {
    let state = State {
        phase: Phase::Building,
        progress: Some(Progress {
            percent: 50,
            text: "Building linux-7.1 (3 of 12)".to_string(),
        }),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.buttons.len(), 1);
    assert_eq!(status.view.buttons[0].action, Action::Cancel);
}

#[test]
fn activating_waits_for_password_then_switches() {
    let state = State {
        phase: Phase::Activating,
        awaiting_password: true,
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.message, "Waiting for your password");

    let state = State {
        phase: Phase::Activating,
        awaiting_password: false,
        ..Default::default()
    };
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.message, "Switching to the new system");
}

#[test]
fn rolling_back_shows_the_restoring_message() {
    let state = State {
        phase: Phase::RollingBack,
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.title, "Rolling back");
    assert_eq!(status.view.message, "Restoring the previous system");
}

#[test]
fn done_without_failed_units() {
    let state = State {
        phase: Phase::Done,
        operation: Some(Operation {
            id: "op".to_string(),
            target: Target {
                revision: "deadbeef".to_string(),
                commits: vec![],
                commits_total: 0,
            },
            old_revision: None,
            toplevel: None,
            previous_toplevel: None,
            summary: None,
            roll_back_available: false,
            rolled_back: false,
            roll_back_id: None,
            recorded_id: None,
        }),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.message, "Everything is up to date.");
    assert_eq!(status.view.buttons.len(), 1);
}

#[test]
fn done_with_failed_units_is_plural_and_offers_roll_back() {
    let state = State {
        phase: Phase::Done,
        operation: Some(Operation {
            id: "op".to_string(),
            target: Target {
                revision: "deadbeef".to_string(),
                commits: vec![],
                commits_total: 0,
            },
            old_revision: None,
            toplevel: None,
            previous_toplevel: None,
            summary: Some(Summary {
                old_revision: None,
                new_revision: "deadbeef".to_string(),
                commits: vec![],
                commits_total: 0,
                closure: None,
                downloaded_bytes: 0,
                failed_units: vec!["a.service".to_string(), "b.service".to_string()],
                cleanup: None,
            }),
            roll_back_available: true,
            rolled_back: false,
            roll_back_id: None,
            recorded_id: None,
        }),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.message, "Installed, but 2 services failed.");
    assert!(
        status
            .view
            .buttons
            .iter()
            .any(|b| b.action == Action::RollBack)
    );
}

#[test]
fn done_restart_required_without_pending_boot() {
    let state = State {
        phase: Phase::Done,
        restart_required: true,
        pending_boot: None,
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.title, "Restart to finish the update");
    assert_eq!(
        status.view.message,
        "The new kernel is used after a restart."
    );
}

#[test]
fn done_rolled_back() {
    let state = State {
        phase: Phase::Done,
        operation: Some(Operation {
            id: "op".to_string(),
            target: Target {
                revision: "deadbeef".to_string(),
                commits: vec![],
                commits_total: 0,
            },
            old_revision: None,
            toplevel: None,
            previous_toplevel: None,
            summary: None,
            roll_back_available: false,
            rolled_back: true,
            roll_back_id: None,
            recorded_id: None,
        }),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.title, "Previous system restored");
    assert_eq!(status.view.buttons.len(), 1);
    assert_eq!(status.view.buttons[0].action, Action::Close);
}

#[test]
fn failed_build_says_the_system_was_not_changed() {
    let state = State {
        phase: Phase::Failed,
        failure: Some(Failure {
            stage: FailureStage::Build,
            message: "the build failed".to_string(),
            log: vec![],
        }),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(
        status.view.message,
        "the build failed Your system was not changed."
    );
    assert!(
        !status
            .view
            .buttons
            .iter()
            .any(|b| b.action == Action::RollBack)
    );
}

#[test]
fn failed_activate_offers_roll_back_when_available() {
    let state = State {
        phase: Phase::Failed,
        failure: Some(Failure {
            stage: FailureStage::Activate,
            message: "activation failed".to_string(),
            log: vec![],
        }),
        operation: Some(Operation {
            id: "op".to_string(),
            target: Target {
                revision: "deadbeef".to_string(),
                commits: vec![],
                commits_total: 0,
            },
            old_revision: None,
            toplevel: None,
            previous_toplevel: None,
            summary: None,
            roll_back_available: true,
            rolled_back: false,
            roll_back_id: None,
            recorded_id: None,
        }),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.message, "activation failed");
    assert!(
        status
            .view
            .buttons
            .iter()
            .any(|b| b.action == Action::RollBack)
    );
}

#[test]
fn failed_roll_back_does_not_offer_roll_back_again() {
    let state = State {
        phase: Phase::Failed,
        failure: Some(Failure {
            stage: FailureStage::RollBack,
            message: "the roll back failed".to_string(),
            log: vec![],
        }),
        operation: Some(Operation {
            id: "op".to_string(),
            target: Target {
                revision: "deadbeef".to_string(),
                commits: vec![],
                commits_total: 0,
            },
            old_revision: None,
            toplevel: None,
            previous_toplevel: None,
            summary: None,
            roll_back_available: true,
            rolled_back: false,
            roll_back_id: None,
            recorded_id: None,
        }),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert!(
        !status
            .view
            .buttons
            .iter()
            .any(|b| b.action == Action::RollBack)
    );
}

#[test]
fn failed_password_needed_row() {
    let state = State {
        phase: Phase::Failed,
        password_agent: true,
        failure: Some(Failure {
            stage: FailureStage::Authorize,
            message: flake_updater_view::NO_AGENT_REFUSAL.to_string(),
            log: vec![],
        }),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.title, "Password needed");
    assert_eq!(status.view.buttons[0].action, Action::Retry);
    assert_eq!(status.view.buttons[0].label, "Continue");
}

#[test]
fn failed_clean_offers_update_without_cleanup_when_then_update() {
    let state = State {
        phase: Phase::Failed,
        failure: Some(Failure {
            stage: FailureStage::Clean,
            message: "the helper refused".to_string(),
            log: vec![],
        }),
        cleanup_run: Some(CleanupRun {
            operation_id: "op".to_string(),
            keep: 2,
            then_update: true,
        }),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.title, "Clean-up failed");
    assert!(
        status
            .view
            .buttons
            .iter()
            .any(|b| b.action == Action::SkipClean)
    );
}

#[test]
fn failed_clean_alone_has_no_skip_button() {
    let state = State {
        phase: Phase::Failed,
        failure: Some(Failure {
            stage: FailureStage::Clean,
            message: "the helper refused".to_string(),
            log: vec![],
        }),
        cleanup_run: Some(CleanupRun {
            operation_id: "op".to_string(),
            keep: 2,
            then_update: false,
        }),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.buttons.len(), 2);
    assert!(
        !status
            .view
            .buttons
            .iter()
            .any(|b| b.action == Action::SkipClean)
    );
}

#[test]
fn setup_searching_for_nixos() {
    let state = State {
        phase: Phase::Setup,
        setup: SetupState {
            busy: true,
            ..Default::default()
        },
        popup: Popup::Held,
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.title, "Set up system updates");
    assert_eq!(status.view.message, "Looking for your NixOS configuration.");
    let setup = status.setup.expect("setup data expected");
    assert!(setup.busy);
}

#[test]
fn setup_searching_for_home_manager() {
    let state = State {
        phase: Phase::Setup,
        setup: SetupState {
            busy: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let status_info = info(TargetKind::HomeManager, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(
        status.view.message,
        "Looking for your Home Manager configuration."
    );
}

#[test]
fn setup_folders_found_and_input_present() {
    let state = State {
        phase: Phase::Setup,
        setup: SetupState {
            folders: vec!["/home/me/nixos".to_string()],
            ..Default::default()
        },
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(
        status.view.message,
        "Choose the folder with your NixOS configuration."
    );
    let setup = status.setup.expect("setup data expected");
    assert_eq!(setup.choices.len(), 1);
    assert_eq!(setup.choices[0].path, "/home/me/nixos");
    assert!(setup.input.is_some());
}

#[test]
fn setup_nothing_found() {
    let state = State {
        phase: Phase::Setup,
        setup: SetupState::default(),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(
        status.view.message,
        "No configuration was found. Enter the folder with your flake.nix."
    );
}

#[test]
fn setup_checking_the_choice() {
    let state = State {
        phase: Phase::Setup,
        setup: SetupState {
            busy: true,
            path: "/home/me/nixos".to_string(),
            ..Default::default()
        },
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.message, "Checking /home/me/nixos.");
    assert!(status.view.buttons.is_empty());
}

#[test]
fn setup_pick_configuration_without_preset_offers_another_folder() {
    let state = State {
        phase: Phase::Setup,
        setup: SetupState {
            path: "/home/me/nixos".to_string(),
            configurations: vec!["host".to_string(), "laptop".to_string()],
            ..Default::default()
        },
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(
        status.view.message,
        "This flake has no configuration called host. Choose the one for this computer."
    );
    assert!(
        status
            .view
            .buttons
            .iter()
            .any(|b| b.action == Action::Setup)
    );
    let setup = status.setup.unwrap();
    assert_eq!(setup.choices.len(), 2);
    assert!(setup.input.is_none());
}

#[test]
fn setup_pick_configuration_with_preset_has_no_other_folder_button() {
    let state = State {
        phase: Phase::Setup,
        setup: SetupState {
            path: "/home/me/nixos".to_string(),
            configurations: vec!["host".to_string()],
            ..Default::default()
        },
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, true);
    let status = flake_updater_view::status(&state, &status_info);
    assert!(
        !status
            .view
            .buttons
            .iter()
            .any(|b| b.action == Action::Setup)
    );
    assert_eq!(status.view.buttons.len(), 1);
}

#[test]
fn setup_error_without_preset_has_no_check_again_button() {
    let state = State {
        phase: Phase::Setup,
        setup: SetupState {
            folders: vec!["/home/me/nixos".to_string()],
            error: Some("/no/such/path is not a folder.".to_string()),
            ..Default::default()
        },
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.message, "/no/such/path is not a folder.");
    assert!(
        !status
            .view
            .buttons
            .iter()
            .any(|b| b.action == Action::Check)
    );
    let setup = status.setup.unwrap();
    assert_eq!(setup.choices.len(), 1);
}

#[test]
fn setup_error_with_preset_has_a_check_again_button() {
    let state = State {
        phase: Phase::Setup,
        setup: SetupState {
            error: Some("The remote could not be reached.".to_string()),
            ..Default::default()
        },
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, true);
    let status = flake_updater_view::status(&state, &status_info);
    assert!(
        status
            .view
            .buttons
            .iter()
            .any(|b| b.action == Action::Check)
    );
}
