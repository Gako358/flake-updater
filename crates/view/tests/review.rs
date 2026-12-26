use flake_updater_contracts::conditions::Conditions;
use flake_updater_contracts::config::{Selection, TargetKind};
use flake_updater_contracts::generations::{Generation, GenerationSet};
use flake_updater_contracts::state::{
    LocalChanges, Operation, OperationKind, State, StatusInfo, Target,
};
use flake_updater_contracts::status::{Action, ButtonStyle, Failure, FailureStage, Phase, Summary};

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

fn target() -> Target {
    Target {
        revision: "deadbeef".to_string(),
        commits: Vec::new(),
        commits_total: 1,
    }
}

fn update_operation() -> Operation {
    Operation {
        id: "op".to_string(),
        roll_back_id: None,
        recorded_id: None,
        kind: OperationKind::Update,
        tree: None,
        target: target(),
        old_revision: Some("old-rev".to_string()),
        toplevel: None,
        previous_toplevel: None,
        summary: None,
        roll_back_available: false,
        rolled_back: false,
        at_boot: false,
    }
}

fn local_changes() -> LocalChanges {
    LocalChanges {
        head: "local-head".to_string(),
        tree: "tree-1".to_string(),
        changed: 1,
        unpushed: 0,
        untracked: 0,
    }
}

fn rollback_offer() -> Operation {
    Operation {
        id: "rollback-op".to_string(),
        ..update_operation()
    }
}

fn ready_operation() -> Operation {
    Operation {
        toplevel: Some("/nix/store/new-system".to_string()),
        previous_toplevel: Some("/nix/store/old-system".to_string()),
        summary: Some(Summary {
            old_revision: Some("old-rev".to_string()),
            new_revision: target().revision,
            commits: Vec::new(),
            commits_total: 1,
            closure: None,
            downloaded_bytes: 10,
            failed_units: Vec::new(),
            cleanup: None,
        }),
        ..update_operation()
    }
}

fn ready_state() -> State {
    State {
        phase: Phase::Available,
        ready: true,
        selection: Some(selection()),
        operation: Some(ready_operation()),
        ..Default::default()
    }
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
fn ready_view_shows_the_exact_texts_and_button_order_on_nixos() {
    let state = ready_state();
    let mut status_info = info(TargetKind::Nixos, false);
    status_info.restart_after_install = true;
    let status = flake_updater_view::status(&state, &status_info);

    assert_eq!(status.phase, Phase::Ready);
    assert_eq!(status.view.title, "Ready to install");
    assert_eq!(
        status.view.message,
        "The update is built. Nothing is installed yet."
    );
    assert!(
        status
            .view
            .details
            .iter()
            .any(|detail| detail == "A restart is needed to finish this update.")
    );

    let actions: Vec<Action> = status.view.buttons.iter().map(|b| b.action).collect();
    assert_eq!(
        actions,
        vec![
            Action::Install,
            Action::InstallAtBoot,
            Action::Later1h,
            Action::Later4h,
            Action::LaterTomorrow,
        ]
    );
    assert_eq!(status.view.buttons[0].label, "Install now");
    assert_eq!(status.view.buttons[0].style, ButtonStyle::Primary);
    assert_eq!(status.view.buttons[1].label, "Install at next boot");
}

#[test]
fn ready_view_on_home_manager_has_no_install_at_next_boot_button() {
    let state = ready_state();
    let status_info = info(TargetKind::HomeManager, false);
    let status = flake_updater_view::status(&state, &status_info);

    let actions: Vec<Action> = status.view.buttons.iter().map(|b| b.action).collect();
    assert_eq!(
        actions,
        vec![
            Action::Install,
            Action::Later1h,
            Action::Later4h,
            Action::LaterTomorrow,
        ]
    );
}

#[test]
fn ready_view_says_no_restart_is_needed_when_none_is_required() {
    let state = ready_state();
    let mut status_info = info(TargetKind::Nixos, false);
    status_info.restart_after_install = false;
    let status = flake_updater_view::status(&state, &status_info);
    assert!(
        status
            .view
            .details
            .iter()
            .any(|detail| detail == "No restart is needed.")
    );
}

#[test]
fn battery_warning_shows_the_level_when_known_otherwise_just_on_battery() {
    let state = ready_state();
    let mut status_info = info(TargetKind::Nixos, false);
    status_info.conditions = Conditions {
        on_battery: true,
        battery_percent: Some(34),
        metered: false,
    };
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(
        status.view.details.first(),
        Some(&"On battery, 34%.".to_string())
    );

    status_info.conditions.battery_percent = None;
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(
        status.view.details.first(),
        Some(&"On battery.".to_string())
    );
}

#[test]
fn metered_warning_appears_on_available_but_not_on_ready() {
    let mut status_info = info(TargetKind::Nixos, false);
    status_info.conditions = Conditions {
        on_battery: false,
        battery_percent: None,
        metered: true,
    };

    let available = State {
        phase: Phase::Available,
        selection: Some(selection()),
        target: Some(target()),
        ..Default::default()
    };
    let available_status = flake_updater_view::status(&available, &status_info);
    assert!(
        available_status
            .view
            .details
            .iter()
            .any(|detail| detail == "Metered connection.")
    );

    let ready_status = flake_updater_view::status(&ready_state(), &status_info);
    assert!(
        !ready_status
            .view
            .details
            .iter()
            .any(|detail| detail == "Metered connection.")
    );
}

#[test]
fn battery_warning_appears_next_to_the_update_offer_without_touching_its_buttons() {
    let state = State {
        phase: Phase::Available,
        selection: Some(selection()),
        target: Some(target()),
        ..Default::default()
    };
    let without_conditions = flake_updater_view::status(&state, &info(TargetKind::Nixos, false));

    let mut with_warning_info = info(TargetKind::Nixos, false);
    with_warning_info.conditions = Conditions {
        on_battery: true,
        battery_percent: Some(50),
        metered: false,
    };
    let with_conditions = flake_updater_view::status(&state, &with_warning_info);

    assert!(
        with_conditions
            .view
            .details
            .iter()
            .any(|detail| detail == "On battery, 50%.")
    );
    assert_eq!(
        with_conditions.view.buttons,
        without_conditions.view.buttons
    );
}

#[test]
fn no_conditions_leave_the_available_view_unchanged() {
    let state = State {
        phase: Phase::Available,
        selection: Some(selection()),
        target: Some(target()),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.title, "System update available");
    assert!(
        !status
            .view
            .details
            .iter()
            .any(|detail| detail.starts_with("On battery") || detail == "Metered connection.")
    );
}

#[test]
fn status_phase_is_ready_while_state_phase_stays_available() {
    let state = ready_state();
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(state.phase, Phase::Available);
    assert_eq!(status.phase, Phase::Ready);
}

#[test]
fn no_cleanup_offer_is_shown_while_ready() {
    let state = State {
        generations: Some(generations(&[1, 2, 3, 4, 5])),
        ..ready_state()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert!(status.cleanup.is_none());
}

#[test]
fn checking_for_updates_does_not_replace_the_title_while_ready() {
    let state = State {
        checking: true,
        ..ready_state()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.title, "Ready to install");
}

#[test]
fn a_rolled_back_operation_that_needs_a_restart_offers_restart_now() {
    let state = State {
        phase: Phase::Done,
        operation: Some(Operation {
            rolled_back: true,
            ..update_operation()
        }),
        restart_required: true,
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.title, "Restart to finish the roll back");
    assert_eq!(
        status.view.message,
        "The previous system is used after a restart."
    );
    assert_eq!(status.view.buttons.len(), 2);
    assert_eq!(status.view.buttons[0].action, Action::Restart);
    assert_eq!(status.view.buttons[0].label, "Restart now");
    assert_eq!(status.view.buttons[0].style, ButtonStyle::Primary);
    assert_eq!(status.view.buttons[1].action, Action::Close);
    assert_eq!(status.view.buttons[1].label, "Later");
}

#[test]
fn failed_roll_back_title_is_roll_back_failed_regardless_of_operation_kind() {
    for kind in [OperationKind::Update, OperationKind::Switch] {
        let state = State {
            phase: Phase::Failed,
            operation: Some(Operation {
                kind,
                roll_back_available: true,
                ..update_operation()
            }),
            failure: Some(Failure {
                stage: FailureStage::RollBack,
                message: "the roll back failed".to_string(),
                log: vec![],
            }),
            ..Default::default()
        };
        let status_info = info(TargetKind::Nixos, false);
        let status = flake_updater_view::status(&state, &status_info);
        assert_eq!(status.view.title, "Roll back failed");
    }
}

#[test]
fn failed_roll_back_with_the_offer_still_available_offers_retry_and_close() {
    let state = State {
        phase: Phase::Failed,
        operation: Some(Operation {
            roll_back_available: true,
            ..update_operation()
        }),
        failure: Some(Failure {
            stage: FailureStage::RollBack,
            message: "the roll back failed".to_string(),
            log: vec![],
        }),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(status.view.buttons.len(), 2);
    assert_eq!(status.view.buttons[0].action, Action::Retry);
    assert_eq!(status.view.buttons[1].action, Action::Close);
}

#[test]
fn failed_roll_back_with_the_offer_gone_shows_only_close() {
    let state = State {
        phase: Phase::Failed,
        operation: Some(Operation {
            roll_back_available: false,
            ..update_operation()
        }),
        failure: Some(Failure {
            stage: FailureStage::RollBack,
            message: "The roll back is no longer available.".to_string(),
            log: vec![],
        }),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert_eq!(
        status.view.message,
        "The roll back is no longer available. Nothing was changed."
    );
    assert_eq!(status.view.buttons.len(), 1);
    assert_eq!(status.view.buttons[0].action, Action::Close);
}

#[test]
fn ready_with_uncommitted_changes_shows_test_and_switch_as_the_last_buttons() {
    for kind in [TargetKind::Nixos, TargetKind::HomeManager] {
        let state = State {
            local: Some(local_changes()),
            ..ready_state()
        };
        let status_info = info(kind, false);
        let status = flake_updater_view::status(&state, &status_info);
        let last_two: Vec<Action> = status
            .view
            .buttons
            .iter()
            .rev()
            .take(2)
            .map(|button| button.action)
            .collect();
        assert_eq!(last_two, vec![Action::Switch, Action::Test]);
    }
}

#[test]
fn ready_without_uncommitted_changes_has_no_test_or_switch_buttons() {
    for kind in [TargetKind::Nixos, TargetKind::HomeManager] {
        let status_info = info(kind, false);
        let status = flake_updater_view::status(&ready_state(), &status_info);
        assert!(
            !status
                .view
                .buttons
                .iter()
                .any(|button| button.action == Action::Test || button.action == Action::Switch)
        );
    }
}

#[test]
fn roll_back_with_an_offer_comes_before_test_and_switch_in_idle_available_blocked_and_ready() {
    let rollback = Some(rollback_offer());
    let local = Some(local_changes());
    let status_info = info(TargetKind::Nixos, false);

    let idle = State {
        phase: Phase::Idle,
        selection: Some(selection()),
        rollback: rollback.clone(),
        local: local.clone(),
        ..Default::default()
    };
    let available = State {
        phase: Phase::Available,
        selection: Some(selection()),
        target: Some(target()),
        rollback: rollback.clone(),
        local: local.clone(),
        ..Default::default()
    };
    let blocked = State {
        phase: Phase::Blocked,
        selection: Some(selection()),
        rollback: rollback.clone(),
        local: local.clone(),
        ..Default::default()
    };
    let ready = State {
        rollback: rollback.clone(),
        local: local.clone(),
        ..ready_state()
    };

    for state in [idle, available, blocked, ready] {
        let status = flake_updater_view::status(&state, &status_info);
        let actions: Vec<Action> = status
            .view
            .buttons
            .iter()
            .map(|button| button.action)
            .collect();
        let last_three = &actions[actions.len() - 3..];
        assert_eq!(last_three, [Action::RollBack, Action::Test, Action::Switch]);
    }
}

#[test]
fn roll_back_with_an_offer_comes_right_after_close_when_done() {
    let state = State {
        phase: Phase::Done,
        operation: Some(update_operation()),
        rollback: Some(rollback_offer()),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    let actions: Vec<Action> = status
        .view
        .buttons
        .iter()
        .map(|button| button.action)
        .collect();
    assert_eq!(actions, vec![Action::Close, Action::RollBack]);
}

#[test]
fn roll_back_is_absent_without_an_offer() {
    let status_info = info(TargetKind::Nixos, false);

    let idle = State {
        phase: Phase::Idle,
        selection: Some(selection()),
        ..Default::default()
    };
    let idle_status = flake_updater_view::status(&idle, &status_info);
    assert!(
        !idle_status
            .view
            .buttons
            .iter()
            .any(|button| button.action == Action::RollBack)
    );

    let done = State {
        phase: Phase::Done,
        operation: Some(update_operation()),
        ..Default::default()
    };
    let done_status = flake_updater_view::status(&done, &status_info);
    assert!(
        !done_status
            .view
            .buttons
            .iter()
            .any(|button| button.action == Action::RollBack)
    );
}

#[test]
fn roll_back_is_absent_after_a_passed_test_even_with_an_offer() {
    let state = State {
        phase: Phase::Done,
        operation: Some(Operation {
            kind: OperationKind::Test,
            ..update_operation()
        }),
        rollback: Some(rollback_offer()),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert!(
        !status
            .view
            .buttons
            .iter()
            .any(|button| button.action == Action::RollBack)
    );
}

#[test]
fn roll_back_is_absent_after_a_finished_roll_back_even_with_an_offer() {
    let state = State {
        phase: Phase::Done,
        operation: Some(Operation {
            rolled_back: true,
            ..update_operation()
        }),
        rollback: Some(rollback_offer()),
        ..Default::default()
    };
    let status_info = info(TargetKind::Nixos, false);
    let status = flake_updater_view::status(&state, &status_info);
    assert!(
        !status
            .view
            .buttons
            .iter()
            .any(|button| button.action == Action::RollBack)
    );
}
