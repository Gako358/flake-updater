use std::path::PathBuf;

use flake_updater_contracts::conditions::Conditions;
use flake_updater_contracts::config::{Selection, TargetKind};
use flake_updater_contracts::generations::{Generation, GenerationSet};
use flake_updater_contracts::state::{
    ActivationRecord, CleanupRun, LocalChanges, Operation, OperationKind, PendingBoot, SetupState,
    State, StatusInfo, Target,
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
        conditions: Conditions::default(),
        restart_after_install: false,
        review: true,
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

fn checkout_selection() -> Selection {
    Selection {
        checkout: Some(PathBuf::from("/etc/nixos")),
        remote: None,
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

fn local_changes(tree: &str, changed: u32, unpushed: u32, untracked: u32) -> LocalChanges {
    LocalChanges {
        head: "deadbeef".to_string(),
        tree: tree.to_string(),
        changed,
        unpushed,
        untracked,
    }
}

fn operation_with_kind(kind: OperationKind) -> Operation {
    Operation {
        id: "op".to_string(),
        roll_back_id: None,
        recorded_id: None,
        kind,
        tree: None,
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
        at_boot: false,
        generation: None,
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
fn a_later_check_shows_in_the_title_and_keeps_the_buttons() {
    for phase in [Phase::Idle, Phase::Available, Phase::Blocked] {
        let mut state = State {
            phase,
            selection: Some(selection()),
            relation: Relation::UpToDate,
            last_check: Some(1),
            ..Default::default()
        };
        let status_info = info(TargetKind::Nixos, true);
        let resting = flake_updater_view::status(&state, &status_info).view;
        state.checking = true;
        let checking = flake_updater_view::status(&state, &status_info).view;
        assert_ne!(resting.title, "Checking for updates");
        assert_eq!(checking.title, "Checking for updates");
        assert_eq!(checking.buttons, resting.buttons);
    }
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
                created: None,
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
            kind: OperationKind::Update,
            tree: None,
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
            at_boot: false,
            generation: None,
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
    let operation = Operation {
        id: "op".to_string(),
        kind: OperationKind::Update,
        tree: None,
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
        at_boot: false,
        generation: None,
    };
    let state = State {
        phase: Phase::Done,
        operation: Some(operation.clone()),
        rollback: Some(operation),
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
            kind: OperationKind::Update,
            tree: None,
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
            at_boot: false,
            generation: None,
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
            kind: OperationKind::Update,
            tree: None,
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
            at_boot: false,
            generation: None,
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
            kind: OperationKind::Update,
            tree: None,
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
            at_boot: false,
            generation: None,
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
    let error = "This flake has no configuration called me@host or me. Set services.flake-updater.settings.configuration to one of: laptop, work.";
    let state = State {
        phase: Phase::Setup,
        setup: SetupState {
            error: Some(error.to_string()),
            ..Default::default()
        },
        ..Default::default()
    };
    let status_info = info(TargetKind::HomeManager, true);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.title, "Could not read your configuration");
    assert_eq!(status.view.message, error);
    assert!(
        status
            .view
            .buttons
            .iter()
            .any(|b| b.action == Action::Check)
    );
}

#[test]
fn a_preset_never_shows_setup_choices() {
    let status_info = info(TargetKind::Nixos, true);

    let busy_state = State {
        phase: Phase::Setup,
        setup: SetupState {
            busy: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let busy = flake_updater_view::status(&busy_state, &status_info);
    assert_eq!(busy.view.title, "Starting");
    assert!(busy.setup.is_none());

    let error_state = State {
        phase: Phase::Setup,
        setup: SetupState {
            error: Some("This flake has no configuration called my-host.".to_string()),
            ..Default::default()
        },
        ..Default::default()
    };
    let error = flake_updater_view::status(&error_state, &status_info);
    assert_eq!(error.view.title, "Could not read your configuration");
    assert!(error.setup.is_none());

    let offline_state = State {
        phase: Phase::Setup,
        last_check_error: Some("The remote could not be reached.".to_string()),
        ..Default::default()
    };
    let offline = flake_updater_view::status(&offline_state, &status_info);
    assert_eq!(offline.view.title, "Could not check for updates");
    assert!(offline.setup.is_none());
}

#[test]
fn local_changes_add_test_and_switch_to_every_resting_view() {
    let status_info = info(TargetKind::Nixos, false);
    let changes = local_changes("tree", 2, 1, 0);

    let idle = State {
        phase: Phase::Idle,
        selection: Some(selection()),
        relation: Relation::UpToDate,
        local: Some(changes.clone()),
        ..Default::default()
    };
    let status = flake_updater_view::status(&idle, &status_info);
    let last_two = &status.view.buttons[status.view.buttons.len() - 2..];
    assert_eq!(last_two[0].action, Action::Test);
    assert_eq!(last_two[1].action, Action::Switch);

    let available = State {
        phase: Phase::Available,
        selection: Some(selection()),
        target: Some(Target {
            revision: "deadbeef".to_string(),
            commits: vec![],
            commits_total: 1,
        }),
        local: Some(changes.clone()),
        ..Default::default()
    };
    let status = flake_updater_view::status(&available, &status_info);
    let last_two = &status.view.buttons[status.view.buttons.len() - 2..];
    assert_eq!(last_two[0].action, Action::Test);
    assert_eq!(last_two[1].action, Action::Switch);

    let blocked = State {
        phase: Phase::Blocked,
        selection: Some(selection()),
        blocker: Some(Blocker::UncommittedChanges {
            count: 1,
            files: vec![],
        }),
        local: Some(changes),
        ..Default::default()
    };
    let status = flake_updater_view::status(&blocked, &status_info);
    let last_two = &status.view.buttons[status.view.buttons.len() - 2..];
    assert_eq!(last_two[0].action, Action::Test);
    assert_eq!(last_two[1].action, Action::Switch);
}

#[test]
fn no_local_changes_adds_no_buttons() {
    let state = State {
        phase: Phase::Idle,
        selection: Some(selection()),
        relation: Relation::UpToDate,
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert!(
        !status
            .view
            .buttons
            .iter()
            .any(|b| b.action == Action::Test || b.action == Action::Switch)
    );
}

#[test]
fn untracked_files_are_mentioned() {
    let state = State {
        phase: Phase::Idle,
        selection: Some(selection()),
        relation: Relation::UpToDate,
        local: Some(local_changes("tree", 1, 0, 3)),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert!(
        status
            .view
            .details
            .iter()
            .any(|d| d == "Files that git does not track are left out (3). Add them with git add.")
    );
}

#[test]
fn local_changes_are_counted_and_zero_parts_are_left_out() {
    let status_info = info(TargetKind::Nixos, false);
    let cases = [
        (
            2,
            3,
            "Your checkout has 2 uncommitted changes and 3 unpushed commits.",
        ),
        (
            1,
            1,
            "Your checkout has 1 uncommitted change and 1 unpushed commit.",
        ),
        (1, 0, "Your checkout has 1 uncommitted change."),
        (2, 0, "Your checkout has 2 uncommitted changes."),
        (0, 1, "Your checkout has 1 unpushed commit."),
        (0, 2, "Your checkout has 2 unpushed commits."),
    ];
    for (changed, unpushed, expected) in cases {
        let state = State {
            phase: Phase::Idle,
            selection: Some(selection()),
            relation: Relation::UpToDate,
            local: Some(local_changes("tree", changed, unpushed, 0)),
            ..Default::default()
        };
        let status = flake_updater_view::status(&state, &status_info);
        assert_eq!(
            status.view.details,
            vec![
                "Follows main in https://example.invalid/flake.git for host.".to_string(),
                expected.to_string(),
                "Warning: these changes have not passed the test.".to_string(),
            ]
        );
    }
}

#[test]
fn untested_changes_warn_and_tested_changes_do_not() {
    let status_info = info(TargetKind::Nixos, false);
    let changes = local_changes("tree", 1, 0, 0);

    let untested = State {
        phase: Phase::Idle,
        selection: Some(selection()),
        relation: Relation::UpToDate,
        local: Some(changes.clone()),
        ..Default::default()
    };
    let status = flake_updater_view::status(&untested, &status_info);
    assert!(
        status
            .view
            .details
            .iter()
            .any(|d| d == "Warning: these changes have not passed the test.")
    );

    let tested = State {
        phase: Phase::Idle,
        selection: Some(selection()),
        relation: Relation::UpToDate,
        local: Some(changes.clone()),
        tested: Some(changes.tree.clone()),
        ..Default::default()
    };
    let status = flake_updater_view::status(&tested, &status_info);
    assert!(
        status
            .view
            .details
            .iter()
            .any(|d| d == "These changes passed the test.")
    );
}

#[test]
fn testing_and_switching_have_their_own_titles() {
    let status_info = info(TargetKind::Nixos, false);

    let testing = State {
        phase: Phase::Building,
        operation: Some(operation_with_kind(OperationKind::Test)),
        progress: Some(Progress {
            percent: 50,
            text: "Checking the flake".to_string(),
        }),
        ..Default::default()
    };
    let status = flake_updater_view::status(&testing, &status_info);
    assert_eq!(status.view.title, "Testing your changes");
    assert_eq!(
        status.view.message,
        "Checking the flake You can close this window. The test continues."
    );

    let switching = State {
        phase: Phase::Building,
        operation: Some(operation_with_kind(OperationKind::Switch)),
        progress: Some(Progress {
            percent: 50,
            text: "Building".to_string(),
        }),
        ..Default::default()
    };
    let status = flake_updater_view::status(&switching, &status_info);
    assert_eq!(status.view.title, "Switching to your changes");
    assert_eq!(
        status.view.message,
        "Building You can close this window. The switch continues."
    );
}

#[test]
fn a_passed_test_offers_the_switch_even_when_a_restart_is_pending() {
    let state = State {
        phase: Phase::Done,
        operation: Some(operation_with_kind(OperationKind::Test)),
        restart_required: true,
        tested: Some("tree".to_string()),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.title, "Test passed");
    assert!(
        status
            .view
            .buttons
            .iter()
            .any(|b| b.action == Action::Switch && b.style == ButtonStyle::Primary)
    );
}

#[test]
fn a_switch_that_needs_a_restart_says_so() {
    let status_info = info(TargetKind::Nixos, false);

    let pending_boot = State {
        phase: Phase::Done,
        operation: Some(operation_with_kind(OperationKind::Switch)),
        restart_required: true,
        pending_boot: Some(PendingBoot {
            boot_id: "boot".to_string(),
            revision: "deadbeef".to_string(),
        }),
        ..Default::default()
    };
    let status = flake_updater_view::status(&pending_boot, &status_info);
    assert_eq!(status.view.title, "Restart to finish the switch");
    assert_eq!(
        status.view.message,
        "The changes take effect after a restart."
    );

    let new_kernel = State {
        phase: Phase::Done,
        operation: Some(operation_with_kind(OperationKind::Switch)),
        restart_required: true,
        pending_boot: None,
        ..Default::default()
    };
    let status = flake_updater_view::status(&new_kernel, &status_info);
    assert_eq!(status.view.title, "Restart to finish the switch");
    assert_eq!(
        status.view.message,
        "The new kernel is used after a restart."
    );
}

#[test]
fn a_passed_test_warns_when_the_files_changed_afterwards() {
    let state = State {
        phase: Phase::Done,
        operation: Some(operation_with_kind(OperationKind::Test)),
        tested: Some("old-tree".to_string()),
        local: Some(local_changes("new-tree", 1, 0, 0)),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.title, "Test passed");
    assert!(
        status
            .view
            .details
            .iter()
            .any(|d| d == "Warning: these changes have not passed the test.")
    );
}

#[test]
fn a_switch_has_its_own_done_failed_and_rolled_back_texts() {
    let status_info = info(TargetKind::Nixos, false);

    let done = State {
        phase: Phase::Done,
        operation: Some(operation_with_kind(OperationKind::Switch)),
        ..Default::default()
    };
    let status = flake_updater_view::status(&done, &status_info);
    assert_eq!(status.view.title, "Changes installed");
    assert_eq!(
        status.view.message,
        "The system now runs your local changes."
    );

    let mut rolled_back_operation = operation_with_kind(OperationKind::Switch);
    rolled_back_operation.rolled_back = true;
    let rolled_back = State {
        phase: Phase::Done,
        operation: Some(rolled_back_operation),
        ..Default::default()
    };
    let status = flake_updater_view::status(&rolled_back, &status_info);
    assert_eq!(status.view.title, "Previous system restored");
    assert_eq!(
        status.view.message,
        "Your local changes are no longer installed."
    );

    let failed = State {
        phase: Phase::Failed,
        operation: Some(operation_with_kind(OperationKind::Switch)),
        failure: Some(Failure {
            stage: FailureStage::Activate,
            message: "activation failed".to_string(),
            log: vec![],
        }),
        ..Default::default()
    };
    let status = flake_updater_view::status(&failed, &status_info);
    assert_eq!(status.view.title, "Switch failed");
}

#[test]
fn test_passed_with_restart_required_still_set_shows_plain_close_text() {
    let state = State {
        phase: Phase::Done,
        operation: Some(operation_with_kind(OperationKind::Test)),
        restart_required: true,
        tested: Some("tree".to_string()),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.title, "Test passed");
    let close = status
        .view
        .buttons
        .iter()
        .find(|button| button.action == Action::Close)
        .unwrap();
    assert_eq!(close.tooltip, "Closes this window.");
}

#[test]
fn retry_tooltip_matches_the_register_for_every_stage() {
    let password_needed_state = State {
        phase: Phase::Failed,
        password_agent: true,
        failure: Some(Failure {
            stage: FailureStage::Authorize,
            message: flake_updater_view::NO_AGENT_REFUSAL.to_string(),
            log: vec![],
        }),
        ..Default::default()
    };
    let nixos_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&password_needed_state, &nixos_info);
    let retry = status
        .view
        .buttons
        .iter()
        .find(|button| button.action == Action::Retry)
        .unwrap();
    assert_eq!(
        retry.tooltip,
        "Asks for your password here, then tries again."
    );

    let no_failure_state = State {
        phase: Phase::Failed,
        ..Default::default()
    };
    let status = flake_updater_view::status(&no_failure_state, &nixos_info);
    let retry = status
        .view
        .buttons
        .iter()
        .find(|button| button.action == Action::Retry)
        .unwrap();
    assert_eq!(retry.tooltip, "Tries again.");

    let prepare_build_cases = [
        (
            OperationKind::Update,
            true,
            TargetKind::Nixos,
            "Tries to build the update again. Nothing is installed until you confirm.",
        ),
        (
            OperationKind::Update,
            false,
            TargetKind::Nixos,
            "Tries to build and install the update again. Asks for your password before installing.",
        ),
        (
            OperationKind::Update,
            false,
            TargetKind::HomeManager,
            "Tries to build and install the update again.",
        ),
        (
            OperationKind::Test,
            true,
            TargetKind::Nixos,
            "Runs the test again. Nothing is installed.",
        ),
        (
            OperationKind::Switch,
            false,
            TargetKind::Nixos,
            "Tries to build and install your local changes again. Asks for your password before installing.",
        ),
        (
            OperationKind::Switch,
            false,
            TargetKind::HomeManager,
            "Tries to build and install your local changes again.",
        ),
    ];
    for (kind, review, target_kind, expected) in prepare_build_cases {
        for stage in [FailureStage::Prepare, FailureStage::Build] {
            let state = State {
                phase: Phase::Failed,
                operation: Some(operation_with_kind(kind)),
                failure: Some(Failure {
                    stage,
                    message: "failed".to_string(),
                    log: vec![],
                }),
                ..Default::default()
            };
            let mut status_info = info(target_kind, false);
            status_info.review = review;
            let status = flake_updater_view::status(&state, &status_info);
            let retry = status
                .view
                .buttons
                .iter()
                .find(|button| button.action == Action::Retry)
                .unwrap();
            assert_eq!(retry.tooltip, expected);
        }
    }

    let at_boot_state = State {
        phase: Phase::Failed,
        operation: Some(Operation {
            at_boot: true,
            ..operation_with_kind(OperationKind::Update)
        }),
        failure: Some(Failure {
            stage: FailureStage::Authorize,
            message: "failed".to_string(),
            log: vec![],
        }),
        ..Default::default()
    };
    let status = flake_updater_view::status(&at_boot_state, &nixos_info);
    let retry = status
        .view
        .buttons
        .iter()
        .find(|button| button.action == Action::Retry)
        .unwrap();
    assert_eq!(
        retry.tooltip,
        "Tries again to install the new version for the next restart. Asks for your password."
    );

    for (stage, kind, expected) in [
        (
            FailureStage::Authorize,
            TargetKind::Nixos,
            "Tries to install again and asks for your password.",
        ),
        (
            FailureStage::Activate,
            TargetKind::HomeManager,
            "Tries to install again.",
        ),
    ] {
        let state = State {
            phase: Phase::Failed,
            operation: Some(operation_with_kind(OperationKind::Update)),
            failure: Some(Failure {
                stage,
                message: "failed".to_string(),
                log: vec![],
            }),
            ..Default::default()
        };
        let status_info = info(kind, false);
        let status = flake_updater_view::status(&state, &status_info);
        let retry = status
            .view
            .buttons
            .iter()
            .find(|button| button.action == Action::Retry)
            .unwrap();
        assert_eq!(retry.tooltip, expected);
    }

    for (kind, expected) in [
        (
            TargetKind::Nixos,
            "Tries to restore the previous system again and asks for your password.",
        ),
        (
            TargetKind::HomeManager,
            "Tries to restore the previous system again.",
        ),
    ] {
        let state = State {
            phase: Phase::Failed,
            operation: Some(Operation {
                roll_back_available: true,
                ..operation_with_kind(OperationKind::Update)
            }),
            failure: Some(Failure {
                stage: FailureStage::RollBack,
                message: "failed".to_string(),
                log: vec![],
            }),
            ..Default::default()
        };
        let status_info = info(kind, false);
        let status = flake_updater_view::status(&state, &status_info);
        let retry = status
            .view
            .buttons
            .iter()
            .find(|button| button.action == Action::Retry)
            .unwrap();
        assert_eq!(retry.tooltip, expected);
    }

    let clean_cases = [
        (
            true,
            true,
            TargetKind::Nixos,
            "Tries the clean-up again and asks for your password. The update is then built, and nothing is installed until you confirm.",
        ),
        (
            true,
            true,
            TargetKind::HomeManager,
            "Tries the clean-up again, then builds the update. Nothing is installed until you confirm.",
        ),
        (
            true,
            false,
            TargetKind::Nixos,
            "Tries the clean-up again, then builds and installs the update. Asks for your password.",
        ),
        (
            true,
            false,
            TargetKind::HomeManager,
            "Tries the clean-up again, then builds and installs the update.",
        ),
        (
            false,
            true,
            TargetKind::Nixos,
            "Tries the clean-up again and asks for your password. This cannot be undone.",
        ),
        (
            false,
            true,
            TargetKind::HomeManager,
            "Tries the clean-up again. This cannot be undone.",
        ),
    ];
    for (then_update, review, kind, expected) in clean_cases {
        let state = State {
            phase: Phase::Failed,
            failure: Some(Failure {
                stage: FailureStage::Clean,
                message: "failed".to_string(),
                log: vec![],
            }),
            cleanup_run: Some(CleanupRun {
                operation_id: "op".to_string(),
                keep: 2,
                then_update,
            }),
            ..Default::default()
        };
        let mut status_info = info(kind, false);
        status_info.review = review;
        let status = flake_updater_view::status(&state, &status_info);
        let retry = status
            .view
            .buttons
            .iter()
            .find(|button| button.action == Action::Retry)
            .unwrap();
        assert_eq!(retry.tooltip, expected);
    }
}

fn tooltip_coverage_states(checkout: bool) -> Vec<State> {
    let selection = if checkout {
        checkout_selection()
    } else {
        selection()
    };
    vec![
        State {
            phase: Phase::Idle,
            selection: Some(selection.clone()),
            relation: Relation::Behind,
            target: Some(Target {
                revision: "deadbeef".to_string(),
                commits: vec![],
                commits_total: 1,
            }),
            ..Default::default()
        },
        State {
            phase: Phase::Available,
            selection: Some(selection.clone()),
            target: Some(Target {
                revision: "deadbeef".to_string(),
                commits: vec![],
                commits_total: 1,
            }),
            ..Default::default()
        },
        State {
            phase: Phase::Blocked,
            selection: Some(selection.clone()),
            blocker: Some(Blocker::UncommittedChanges {
                count: 1,
                files: vec![],
            }),
            ..Default::default()
        },
        State {
            phase: Phase::Cleaning,
            progress: Some(Progress {
                percent: 0,
                text: "Removing".to_string(),
            }),
            ..Default::default()
        },
        State {
            phase: Phase::Preparing,
            progress: Some(Progress {
                percent: 1,
                text: "Updating".to_string(),
            }),
            ..Default::default()
        },
        State {
            phase: Phase::Building,
            operation: Some(operation_with_kind(OperationKind::Update)),
            progress: Some(Progress {
                percent: 50,
                text: "Building".to_string(),
            }),
            ..Default::default()
        },
        State {
            phase: Phase::Available,
            ready: true,
            selection: Some(selection.clone()),
            operation: Some(operation_with_kind(OperationKind::Update)),
            ..Default::default()
        },
        State {
            phase: Phase::Activating,
            ..Default::default()
        },
        State {
            phase: Phase::RollingBack,
            ..Default::default()
        },
        State {
            phase: Phase::Done,
            operation: Some(operation_with_kind(OperationKind::Update)),
            ..Default::default()
        },
        State {
            phase: Phase::Failed,
            operation: Some(operation_with_kind(OperationKind::Update)),
            failure: Some(Failure {
                stage: FailureStage::Build,
                message: "failed".to_string(),
                log: vec![],
            }),
            ..Default::default()
        },
        State {
            phase: Phase::Setup,
            setup: SetupState {
                folders: vec!["/home/me/nixos".to_string()],
                ..Default::default()
            },
            ..Default::default()
        },
        State {
            phase: Phase::Setup,
            setup: SetupState {
                error: Some("could not read configuration".to_string()),
                ..Default::default()
            },
            ..Default::default()
        },
        State {
            phase: Phase::Setup,
            setup: SetupState {
                path: "/home/me/nixos".to_string(),
                configurations: vec!["host".to_string(), "laptop".to_string()],
                ..Default::default()
            },
            ..Default::default()
        },
    ]
}

#[test]
fn every_button_has_a_short_non_empty_tooltip_across_phases_kinds_review_and_checkout() {
    for kind in [TargetKind::Nixos, TargetKind::HomeManager] {
        for review in [true, false] {
            for checkout in [true, false] {
                for preset in [false, true] {
                    let mut status_info = info(kind, preset);
                    status_info.review = review;
                    for state in tooltip_coverage_states(checkout) {
                        let status = flake_updater_view::status(&state, &status_info);
                        for button in &status.view.buttons {
                            assert!(
                                !button.tooltip.is_empty(),
                                "empty tooltip for {:?} in phase {:?} (kind {kind:?}, review {review}, checkout {checkout}, preset {preset})",
                                button.action,
                                state.phase
                            );
                            let sentences = button.tooltip.matches('.').count();
                            assert!(
                                (1..=2).contains(&sentences),
                                "tooltip for {:?} in phase {:?} has {sentences} sentences: {:?}",
                                button.action,
                                state.phase,
                                button.tooltip
                            );
                        }
                        if let Some(setup) = &status.setup {
                            for choice in &setup.choices {
                                assert!(
                                    !choice.tooltip.is_empty(),
                                    "empty setup choice tooltip in phase {:?} (kind {kind:?}, preset {preset})",
                                    state.phase
                                );
                            }
                            if let Some(input) = &setup.input {
                                assert!(!input.submit_tooltip.is_empty());
                                assert!(!input.browse_tooltip.is_empty());
                            }
                        }
                    }
                }
            }
        }
    }
}

fn state_offering_roll_back(numbers: &[u32], installed: &str) -> State {
    State {
        phase: Phase::Idle,
        selection: Some(selection()),
        relation: Relation::UpToDate,
        generations: Some(generations(numbers)),
        rollback: Some(Operation {
            toplevel: Some(installed.to_string()),
            roll_back_available: true,
            ..operation_with_kind(OperationKind::Update)
        }),
        ..Default::default()
    }
}

#[test]
fn roll_back_offers_a_choice_only_with_more_than_one_system_to_restore() {
    let set = generations(&[1, 2, 3]);
    let installed = set.generations[2].toplevel.clone();
    let mut state = state_offering_roll_back(&[1, 2, 3], &installed);
    state.activations = vec![ActivationRecord {
        toplevel: set.generations[0].toplevel.clone(),
        revision: "abc1234".to_string(),
        tree: None,
    }];
    let status_info = info(TargetKind::Nixos, false);

    let status = flake_updater_view::status(&state, &status_info);
    let choices: Vec<_> = status
        .roll_back_choices
        .iter()
        .map(|choice| (choice.action, choice.revision.as_deref()))
        .collect();
    assert_eq!(
        choices,
        vec![
            (Action::RollBackTo(2), None),
            (Action::RollBackTo(1), Some("abc1234")),
        ]
    );
    let button = status
        .view
        .buttons
        .iter()
        .find(|button| button.action == Action::RollBack)
        .unwrap();
    assert!(button.tooltip.starts_with("Lets you choose"));

    state.generations = Some(GenerationSet {
        generations: set.generations[1..].to_vec(),
        protected: Vec::new(),
    });
    let status = flake_updater_view::status(&state, &status_info);
    assert!(status.roll_back_choices.is_empty());

    state.generations = Some(set);
    state.rollback = None;
    let status = flake_updater_view::status(&state, &status_info);
    assert!(status.roll_back_choices.is_empty());
}

#[test]
fn a_restored_generation_is_named_in_every_phase() {
    let mut state = state_offering_roll_back(&[1, 2, 3], "installed");
    state.operation = Some(Operation {
        generation: Some(41),
        ..operation_with_kind(OperationKind::Update)
    });
    let status_info = info(TargetKind::Nixos, false);

    state.phase = Phase::Activating;
    let view = flake_updater_view::status(&state, &status_info).view;
    assert_eq!(view.title, "Rolling back");
    assert_eq!(view.message, "Restoring generation 41");

    state.phase = Phase::Done;
    let view = flake_updater_view::status(&state, &status_info).view;
    assert_eq!(view.title, "Generation 41 restored");
    assert!(view.buttons.iter().any(|b| b.action == Action::RollBack));

    state.restart_required = true;
    let view = flake_updater_view::status(&state, &status_info).view;
    assert_eq!(view.title, "Restart to finish the roll back");

    state.phase = Phase::Failed;
    state.failure = Some(Failure {
        stage: FailureStage::Activate,
        message: "boom".to_string(),
        log: Vec::new(),
    });
    let view = flake_updater_view::status(&state, &status_info).view;
    assert_eq!(view.title, "Roll back failed");
    assert_eq!(
        view.buttons[0].tooltip,
        "Tries to restore generation 41 again and asks for your password."
    );
}
