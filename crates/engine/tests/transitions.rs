use flake_updater_contracts::activation::{
    ActivationKind, ActivationOutcome, ActivationReport, ActivationState,
};
use flake_updater_contracts::config::{Selection, TargetKind, Ui};
use flake_updater_contracts::generations::{Generation, GenerationSet};
use flake_updater_contracts::state::{
    ActivationRecord, BuildFailure, BuildOutcome, CheckReport, CleanupRun, Context, Effect, Event,
    Fullscreen, LocalChanges, LocalSource, Operation, OperationKind, PendingBoot, SetupError,
    SetupOutcome, SetupState, State, Target,
};
use flake_updater_contracts::status::{
    Action, Blocker, CleanupResult, Failure, FailureStage, Phase, Popup, Progress, Relation,
};
use flake_updater_engine::{InvalidAction, step};

fn ctx() -> Context {
    Context {
        now: 10_000,
        tomorrow: 100_000,
        boot_id: "boot-1".to_string(),
        fresh_id: "fresh-1".to_string(),
        interval_seconds: 3600,
        ui: Ui::Gtk,
        kind: TargetKind::Nixos,
        preset: false,
        selection_valid: true,
        review: false,
    }
}

fn selection() -> Selection {
    Selection {
        checkout: None,
        remote: Some("https://example.invalid/repo".to_string()),
        branch: "main".to_string(),
        flake_dir: None,
        configuration: "host".to_string(),
        preset: false,
    }
}

fn base_state() -> State {
    State {
        boot_id: "boot-1".to_string(),
        selection: Some(selection()),
        ..Default::default()
    }
}

fn target() -> Target {
    Target {
        revision: "abc123".to_string(),
        commits: Vec::new(),
        commits_total: 1,
    }
}

fn operation() -> Operation {
    Operation {
        id: "op-1".to_string(),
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
        generation: None,
    }
}

fn activation_report(outcome: ActivationOutcome, profile_changed: bool) -> ActivationReport {
    ActivationReport {
        operation_id: "op-1".to_string(),
        uid: 1000,
        kind: ActivationKind::Activate,
        state: ActivationState::Finished,
        outcome: Some(outcome),
        exit_code: Some(0),
        toplevel: "/nix/store/new-system".to_string(),
        previous_toplevel: Some("/nix/store/old-system".to_string()),
        profile_changed,
        message: None,
        failed_units: Vec::new(),
        log: Vec::new(),
        removed: 0,
        freed: None,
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

/// A checkout-backed state with local changes, otherwise like `base_state`.
fn local_state() -> State {
    State {
        selection: Some(Selection {
            checkout: Some(std::path::PathBuf::from("/etc/nixos")),
            ..selection()
        }),
        local: Some(local_changes()),
        ..base_state()
    }
}

// --- State machine: checking -------------------------------------------

#[test]
fn tick_due_in_idle_emits_check_and_advances_next_check() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    state.next_check = 9_999;
    let context = ctx();
    let effects = step(&mut state, Event::Tick, &context).unwrap();
    assert_eq!(
        effects,
        vec![
            Effect::ReadGenerations,
            Effect::Check {
                assume_revision: None
            }
        ]
    );
    assert!(state.checking);
    assert_eq!(state.next_check, context.now + context.interval_seconds);
}

#[test]
fn tick_not_due_is_a_no_op() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    state.next_check = 20_000;
    let context = ctx();
    let effects = step(&mut state, Event::Tick, &context).unwrap();
    assert_eq!(effects, Vec::<Effect>::new());
    assert!(!state.checking);
}

#[test]
fn explicit_check_action_in_available_emits_check() {
    let mut state = base_state();
    state.phase = Phase::Available;
    state.next_check = 20_000;
    let context = ctx();
    let effects = step(&mut state, Event::Invoke(Action::Check), &context).unwrap();
    assert_eq!(
        effects,
        vec![
            Effect::ReadGenerations,
            Effect::Check {
                assume_revision: None
            }
        ]
    );
}

#[test]
fn check_result_up_to_date_goes_idle_and_closes_held_popup() {
    let mut state = base_state();
    state.phase = Phase::Available;
    state.popup = Popup::Held;
    state.target = Some(target());
    let report = CheckReport {
        running: flake_updater_contracts::status::RunningSystem {
            toplevel: "/nix/store/x".to_string(),
            revision: Some("abc".to_string()),
            dirty: false,
        },
        relation: Relation::UpToDate,
        target: None,
        blocker: None,
        identified: None,
        searched: None,
    };
    let effects = step(&mut state, Event::CheckFinished(Ok(report)), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Idle);
    assert_eq!(state.popup, Popup::None);
    assert!(effects.contains(&Effect::CloseNotification));
}

#[test]
fn check_result_behind_revision_skipped_goes_idle_quietly() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    state.skipped_revision = Some("abc123".to_string());
    let report = CheckReport {
        running: flake_updater_contracts::status::RunningSystem {
            toplevel: "/nix/store/x".to_string(),
            revision: Some("old".to_string()),
            dirty: false,
        },
        relation: Relation::Behind,
        target: Some(target()),
        blocker: None,
        identified: None,
        searched: None,
    };
    let effects = step(&mut state, Event::CheckFinished(Ok(report)), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Idle);
    assert_eq!(state.target, None);
    assert_eq!(effects, Vec::<Effect>::new());
}

#[test]
fn check_result_behind_opens_available_and_holds_popup() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    state.popup = Popup::None;
    let report = CheckReport {
        running: flake_updater_contracts::status::RunningSystem {
            toplevel: "/nix/store/x".to_string(),
            revision: Some("old".to_string()),
            dirty: false,
        },
        relation: Relation::Behind,
        target: Some(target()),
        blocker: None,
        identified: None,
        searched: None,
    };
    let effects = step(&mut state, Event::CheckFinished(Ok(report)), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Available);
    assert_eq!(state.popup, Popup::Held);
    assert!(effects.contains(&Effect::ProbeFullscreen));
}

#[test]
fn check_result_behind_with_blocker_goes_blocked() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    let blocker = Blocker::UnpushedCommits { count: 2 };
    let report = CheckReport {
        running: flake_updater_contracts::status::RunningSystem {
            toplevel: "/nix/store/x".to_string(),
            revision: Some("old".to_string()),
            dirty: false,
        },
        relation: Relation::Behind,
        target: Some(target()),
        blocker: Some(blocker.clone()),
        identified: None,
        searched: None,
    };
    let _ = step(&mut state, Event::CheckFinished(Ok(report)), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Blocked);
    assert_eq!(state.blocker, Some(blocker));
}

#[test]
fn check_result_error_sets_error_and_short_retry() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    let context = ctx();
    let effects = step(
        &mut state,
        Event::CheckFinished(Err("offline".to_string())),
        &context,
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Idle);
    assert_eq!(state.last_check_error, Some("offline".to_string()));
    assert_eq!(
        state.next_check,
        context.now + context.interval_seconds.min(900)
    );
    assert_eq!(effects, Vec::<Effect>::new());
}

#[test]
fn later_1h_snoozes_and_closes_popup_and_notification() {
    let mut state = base_state();
    state.phase = Phase::Available;
    state.popup = Popup::Show;
    let context = ctx();
    let effects = step(&mut state, Event::Invoke(Action::Later1h), &context).unwrap();
    assert_eq!(state.phase, Phase::Available);
    assert_eq!(state.snoozed_until, Some(context.now + 3600));
    assert_eq!(state.popup, Popup::None);
    assert!(effects.contains(&Effect::CloseNotification));
}

#[test]
fn tick_with_expired_snooze_clears_it_and_checks() {
    let mut state = base_state();
    state.phase = Phase::Available;
    state.snoozed_until = Some(9_999);
    state.next_check = 999_999;
    let effects = step(&mut state, Event::Tick, &ctx()).unwrap();
    assert_eq!(state.snoozed_until, None);
    assert_eq!(
        effects,
        vec![
            Effect::ReadGenerations,
            Effect::Check {
                assume_revision: None
            }
        ]
    );
}

// --- Update, prepare, build ----------------------------------------------

#[test]
fn update_action_from_available_without_checkout_starts_building() {
    let mut state = base_state();
    state.phase = Phase::Available;
    state.target = Some(target());
    let context = ctx();
    let effects = step(&mut state, Event::Invoke(Action::Update), &context).unwrap();
    assert_eq!(state.phase, Phase::Building);
    assert_eq!(
        effects,
        vec![Effect::Build {
            target: "abc123".to_string()
        }]
    );
    assert_eq!(state.operation.as_ref().unwrap().id, "fresh-1");
}

#[test]
fn update_action_with_checkout_starts_preparing() {
    let mut state = base_state();
    state.phase = Phase::Available;
    state.target = Some(target());
    state.selection = Some(Selection {
        checkout: Some(std::path::PathBuf::from("/etc/nixos")),
        ..selection()
    });
    let effects = step(&mut state, Event::Invoke(Action::Update), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Preparing);
    assert_eq!(
        effects,
        vec![Effect::Prepare {
            target: "abc123".to_string()
        }]
    );
}

#[test]
fn update_action_valid_from_idle_with_a_target() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    state.target = Some(target());
    let effects = step(&mut state, Event::Invoke(Action::Update), &ctx());
    assert!(effects.is_ok());
    assert_eq!(state.phase, Phase::Building);
}

#[test]
fn update_action_clears_last_cleanup() {
    let mut state = base_state();
    state.phase = Phase::Available;
    state.target = Some(target());
    state.last_cleanup = Some(CleanupResult {
        removed: 3,
        freed: Some("1 GiB".to_string()),
    });
    let _ = step(&mut state, Event::Invoke(Action::Update), &ctx()).unwrap();
    assert_eq!(state.last_cleanup, None);
}

#[test]
fn prepare_finished_ok_none_starts_building() {
    let mut state = base_state();
    state.phase = Phase::Preparing;
    state.operation = Some(operation());
    let effects = step(&mut state, Event::PrepareFinished(Ok(None)), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Building);
    assert_eq!(
        effects,
        vec![Effect::Build {
            target: "abc123".to_string()
        }]
    );
}

#[test]
fn prepare_finished_blocker_goes_blocked() {
    let mut state = base_state();
    state.phase = Phase::Preparing;
    state.operation = Some(operation());
    let blocker = Blocker::MergeRefused {
        message: "diverged".to_string(),
    };
    let effects = step(
        &mut state,
        Event::PrepareFinished(Ok(Some(blocker.clone()))),
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Blocked);
    assert_eq!(state.blocker, Some(blocker));
    assert_eq!(state.operation, None);
    assert!(effects.contains(&Effect::ProbeFullscreen));
}

#[test]
fn prepare_finished_error_goes_failed_prepare() {
    let mut state = base_state();
    state.phase = Phase::Preparing;
    state.operation = Some(operation());
    let _ = step(
        &mut state,
        Event::PrepareFinished(Err("git error".to_string())),
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Failed);
    assert_eq!(state.failure.as_ref().unwrap().stage, FailureStage::Prepare);
}

#[test]
fn build_progress_percent_never_decreases() {
    let mut state = base_state();
    state.phase = Phase::Building;
    let _ = step(
        &mut state,
        Event::BuildProgress(Progress {
            percent: 40,
            text: "downloading".to_string(),
        }),
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.progress.as_ref().unwrap().percent, 40);

    let _ = step(
        &mut state,
        Event::BuildProgress(Progress {
            percent: 10,
            text: "malformed line".to_string(),
        }),
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.progress.as_ref().unwrap().percent, 40);
    assert_eq!(state.progress.as_ref().unwrap().text, "malformed line");

    let _ = step(
        &mut state,
        Event::BuildProgress(Progress {
            percent: 75,
            text: "building".to_string(),
        }),
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.progress.as_ref().unwrap().percent, 75);
}

#[test]
fn cancel_action_while_building_sets_cancelling() {
    let mut state = base_state();
    state.phase = Phase::Building;
    let effects = step(&mut state, Event::Invoke(Action::Cancel), &ctx()).unwrap();
    assert!(state.cancelling);
    assert_eq!(effects, vec![Effect::CancelBuild]);
}

#[test]
fn build_finished_same_toplevel_goes_done_without_activation() {
    let mut state = base_state();
    state.phase = Phase::Building;
    state.operation = Some(operation());
    state.popup = Popup::None;
    let outcome = BuildOutcome {
        toplevel: "/nix/store/same".to_string(),
        previous_toplevel: "/nix/store/same".to_string(),
        downloaded_bytes: 0,
        closure: None,
        local: None,
    };
    let effects = step(&mut state, Event::BuildFinished(Ok(outcome)), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Done);
    assert_eq!(state.activations.len(), 1);
    assert!(effects.contains(&Effect::RemoveOutLink));
    assert!(effects.contains(&Effect::RestartDaemon));
    assert!(!effects.iter().any(|e| matches!(e, Effect::Activate { .. })));
}

#[test]
fn build_finished_new_toplevel_goes_activating() {
    let mut state = base_state();
    state.phase = Phase::Building;
    state.operation = Some(operation());
    let outcome = BuildOutcome {
        toplevel: "/nix/store/new".to_string(),
        previous_toplevel: "/nix/store/old".to_string(),
        downloaded_bytes: 10,
        closure: None,
        local: None,
    };
    let effects = step(&mut state, Event::BuildFinished(Ok(outcome)), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Activating);
    assert!(state.awaiting_password);
    assert_eq!(
        effects,
        vec![Effect::Activate {
            operation_id: "op-1".to_string(),
            toplevel: "/nix/store/new".to_string(),
            at_boot: false
        }]
    );
}

#[test]
fn build_finished_cancelled_returns_to_available() {
    let mut state = base_state();
    state.phase = Phase::Building;
    state.operation = Some(operation());
    state.cancelling = true;
    let effects = step(
        &mut state,
        Event::BuildFinished(Err(BuildFailure::Cancelled)),
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Available);
    assert!(!state.cancelling);
    assert_eq!(effects, Vec::<Effect>::new());
}

#[test]
fn build_finished_failed_goes_failed_build() {
    let mut state = base_state();
    state.phase = Phase::Building;
    state.operation = Some(operation());
    let _ = step(
        &mut state,
        Event::BuildFinished(Err(BuildFailure::Failed {
            message: "no space".to_string(),
            log: vec!["line".to_string()],
        })),
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Failed);
    assert_eq!(state.failure.as_ref().unwrap().stage, FailureStage::Build);
}

// --- Activation ------------------------------------------------------

#[test]
fn activation_started_clears_awaiting_password() {
    let mut state = base_state();
    state.phase = Phase::Activating;
    state.awaiting_password = true;
    let effects = step(&mut state, Event::ActivationStarted, &ctx()).unwrap();
    assert!(!state.awaiting_password);
    assert_eq!(effects, Vec::<Effect>::new());
}

#[test]
fn activation_refused_goes_failed_authorize() {
    let mut state = base_state();
    state.phase = Phase::Activating;
    state.operation = Some(operation());
    let _ = step(
        &mut state,
        Event::ActivationRefused {
            message: "cancelled".to_string(),
            no_agent: false,
        },
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Failed);
    assert_eq!(
        state.failure.as_ref().unwrap().stage,
        FailureStage::Authorize
    );
    assert!(!state.password_agent);
}

#[test]
fn activation_refused_no_agent_on_panel_sets_password_agent_and_sticks() {
    let mut state = base_state();
    state.phase = Phase::Activating;
    state.operation = Some(operation());
    let mut context = ctx();
    context.ui = Ui::Panel;
    let _ = step(
        &mut state,
        Event::ActivationRefused {
            message: "no agent".to_string(),
            no_agent: true,
        },
        &context,
    )
    .unwrap();
    assert!(state.password_agent);

    // Stays set across later, unrelated steps until the daemon restarts.
    let _ = step(&mut state, Event::Invoke(Action::Retry), &context).unwrap();
    assert!(state.password_agent);
}

#[test]
fn activation_refused_no_agent_on_gtk_does_not_set_password_agent() {
    let mut state = base_state();
    state.phase = Phase::Activating;
    state.operation = Some(operation());
    let _ = step(
        &mut state,
        Event::ActivationRefused {
            message: "no agent".to_string(),
            no_agent: true,
        },
        &ctx(),
    )
    .unwrap();
    assert!(!state.password_agent);
}

#[test]
fn activation_reported_switched_goes_done() {
    let mut state = base_state();
    state.phase = Phase::Activating;
    state.operation = Some(Operation {
        toplevel: Some("/nix/store/new-system".to_string()),
        ..operation()
    });
    let effects = step(
        &mut state,
        Event::ActivationReported {
            report: Some(activation_report(ActivationOutcome::Switched, true)),
            current_toplevel: "/nix/store/new-system".to_string(),
            restart_required: false,
        },
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Done);
    assert!(state.operation.as_ref().unwrap().roll_back_available);
    assert_eq!(state.activations.len(), 1);
    assert!(effects.contains(&Effect::RemoveOutLink));
    assert!(effects.contains(&Effect::RestartDaemon));
}

#[test]
fn activation_reported_next_boot_sets_pending_boot_and_restart_required() {
    let mut state = base_state();
    state.phase = Phase::Activating;
    state.operation = Some(Operation {
        toplevel: Some("/nix/store/new-system".to_string()),
        ..operation()
    });
    let context = ctx();
    let _ = step(
        &mut state,
        Event::ActivationReported {
            report: Some(activation_report(ActivationOutcome::NextBoot, true)),
            current_toplevel: "/nix/store/old-system".to_string(),
            restart_required: false,
        },
        &context,
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Done);
    assert!(state.restart_required);
    assert_eq!(
        state.pending_boot,
        Some(PendingBoot {
            boot_id: context.boot_id.clone(),
            revision: "abc123".to_string()
        })
    );
}

#[test]
fn activation_reported_failed_sets_roll_back_available_from_profile_changed() {
    let mut state = base_state();
    state.phase = Phase::Activating;
    state.operation = Some(operation());
    let mut report = activation_report(ActivationOutcome::Failed, true);
    report.message = Some("switch failed".to_string());
    let _ = step(
        &mut state,
        Event::ActivationReported {
            report: Some(report),
            current_toplevel: "/nix/store/old".to_string(),
            restart_required: false,
        },
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Failed);
    assert_eq!(
        state.failure.as_ref().unwrap().stage,
        FailureStage::Activate
    );
    assert!(state.operation.as_ref().unwrap().roll_back_available);
}

#[test]
fn activation_report_missing_with_matching_toplevel_goes_done() {
    let mut state = base_state();
    state.phase = Phase::Activating;
    state.operation = Some(Operation {
        toplevel: Some("/nix/store/current".to_string()),
        ..operation()
    });
    let effects = step(
        &mut state,
        Event::ActivationReported {
            report: None,
            current_toplevel: "/nix/store/current".to_string(),
            restart_required: false,
        },
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Done);
    // A matching toplevel means nothing was activated, unlike a normal success.
    assert!(!effects.contains(&Effect::RemoveOutLink));
    assert!(!effects.contains(&Effect::RestartDaemon));
}

#[test]
fn activation_report_missing_with_mismatched_toplevel_goes_failed() {
    let mut state = base_state();
    state.phase = Phase::Activating;
    state.operation = Some(Operation {
        toplevel: Some("/nix/store/expected".to_string()),
        ..operation()
    });
    let _ = step(
        &mut state,
        Event::ActivationReported {
            report: None,
            current_toplevel: "/nix/store/other".to_string(),
            restart_required: false,
        },
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Failed);
    assert_eq!(
        state.failure.as_ref().unwrap().stage,
        FailureStage::Activate
    );
}

// --- Retry, roll back, restart, close -------------------------------------

#[test]
fn retry_from_failed_prepare_goes_preparing() {
    let mut state = base_state();
    state.phase = Phase::Failed;
    state.operation = Some(operation());
    state.failure = Some(Failure {
        stage: FailureStage::Prepare,
        message: "e".to_string(),
        log: Vec::new(),
    });
    let effects = step(&mut state, Event::Invoke(Action::Retry), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Preparing);
    assert_eq!(state.failure, None);
    assert_eq!(
        effects,
        vec![Effect::Prepare {
            target: "abc123".to_string()
        }]
    );
}

#[test]
fn retry_from_failed_build_goes_building() {
    let mut state = base_state();
    state.phase = Phase::Failed;
    state.operation = Some(operation());
    state.failure = Some(Failure {
        stage: FailureStage::Build,
        message: "e".to_string(),
        log: Vec::new(),
    });
    let effects = step(&mut state, Event::Invoke(Action::Retry), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Building);
    assert_eq!(
        effects,
        vec![Effect::Build {
            target: "abc123".to_string()
        }]
    );
}

#[test]
fn retry_from_failed_authorize_uses_a_new_operation_id_without_rebuild() {
    let mut state = base_state();
    state.phase = Phase::Failed;
    state.operation = Some(Operation {
        toplevel: Some("/nix/store/new".to_string()),
        ..operation()
    });
    state.failure = Some(Failure {
        stage: FailureStage::Authorize,
        message: "e".to_string(),
        log: Vec::new(),
    });
    let effects = step(&mut state, Event::Invoke(Action::Retry), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Activating);
    assert_eq!(state.operation.as_ref().unwrap().id, "fresh-1");
    assert_eq!(
        effects,
        vec![Effect::Activate {
            operation_id: "fresh-1".to_string(),
            toplevel: "/nix/store/new".to_string(),
            at_boot: false
        }]
    );
}

#[test]
fn roll_back_action_from_failed_activate_when_available() {
    let mut state = base_state();
    state.phase = Phase::Failed;
    state.operation = Some(Operation {
        roll_back_available: true,
        ..operation()
    });
    state.failure = Some(Failure {
        stage: FailureStage::Activate,
        message: "e".to_string(),
        log: Vec::new(),
    });
    let effects = step(&mut state, Event::Invoke(Action::RollBack), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::RollingBack);
    // The first roll back never touches the activation's own ID: it takes a
    // fresh ID for itself and sends the activation's ID as the failed one.
    assert_eq!(state.operation.as_ref().unwrap().id, "op-1");
    assert_eq!(
        state.operation.as_ref().unwrap().roll_back_id,
        Some("fresh-1".to_string())
    );
    assert_eq!(
        effects,
        vec![Effect::RollBack {
            operation_id: "fresh-1".to_string(),
            failed_operation_id: "op-1".to_string()
        }]
    );
}

#[test]
fn roll_back_action_from_done_with_failed_units_when_available() {
    let mut state = base_state();
    state.phase = Phase::Done;
    state.operation = Some(Operation {
        roll_back_available: true,
        ..operation()
    });
    state.rollback = Some(Operation {
        roll_back_available: true,
        ..operation()
    });
    let effects = step(&mut state, Event::Invoke(Action::RollBack), &ctx());
    assert!(effects.is_ok());
    assert_eq!(state.phase, Phase::RollingBack);
}

#[test]
fn roll_back_action_invalid_when_not_available() {
    let mut state = base_state();
    state.phase = Phase::Done;
    state.operation = Some(operation());
    let result = step(&mut state, Event::Invoke(Action::RollBack), &ctx());
    assert_eq!(result, Err(InvalidAction(Action::RollBack)));
    assert_eq!(state.phase, Phase::Done);
}

#[test]
fn rolling_back_switched_goes_done_and_records_rolled_back() {
    let mut state = base_state();
    state.phase = Phase::RollingBack;
    state.operation = Some(operation());
    state.pending_boot = Some(PendingBoot {
        boot_id: "boot-1".to_string(),
        revision: "abc123".to_string(),
    });
    state.restart_required = true;
    let _ = step(
        &mut state,
        Event::ActivationReported {
            report: Some(activation_report(ActivationOutcome::Switched, true)),
            current_toplevel: "/nix/store/old-system".to_string(),
            restart_required: false,
        },
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Done);
    assert!(state.operation.as_ref().unwrap().rolled_back);
    assert_eq!(state.skipped_revision, Some("abc123".to_string()));
    assert_eq!(state.pending_boot, None);
    assert!(!state.restart_required);
}

#[test]
fn rolling_back_failed_goes_failed_roll_back() {
    let mut state = base_state();
    state.phase = Phase::RollingBack;
    state.operation = Some(operation());
    let _ = step(
        &mut state,
        Event::ActivationReported {
            report: Some(activation_report(ActivationOutcome::Failed, false)),
            current_toplevel: "/nix/store/old".to_string(),
            restart_required: false,
        },
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Failed);
    assert_eq!(
        state.failure.as_ref().unwrap().stage,
        FailureStage::RollBack
    );
}

#[test]
fn retry_from_failed_roll_back_keeps_operation_id_and_gets_a_new_roll_back_id() {
    let mut state = base_state();
    state.phase = Phase::Failed;
    state.operation = Some(Operation {
        roll_back_id: Some("rb-1".to_string()),
        ..operation()
    });
    state.failure = Some(Failure {
        stage: FailureStage::RollBack,
        message: "e".to_string(),
        log: Vec::new(),
    });
    let effects = step(&mut state, Event::Invoke(Action::Retry), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::RollingBack);
    // operation.id (the activation's own ID) never changes for a roll back.
    assert_eq!(state.operation.as_ref().unwrap().id, "op-1");
    assert_eq!(
        state.operation.as_ref().unwrap().roll_back_id,
        Some("fresh-1".to_string())
    );
    assert_eq!(
        effects,
        vec![Effect::RollBack {
            operation_id: "fresh-1".to_string(),
            failed_operation_id: "op-1".to_string()
        }]
    );
}

#[test]
fn second_retry_from_failed_roll_back_still_uses_the_original_failed_operation_id() {
    let mut state = base_state();
    state.phase = Phase::Failed;
    state.operation = Some(Operation {
        roll_back_id: Some("rb-1".to_string()),
        ..operation()
    });
    state.failure = Some(Failure {
        stage: FailureStage::RollBack,
        message: "first failure".to_string(),
        log: Vec::new(),
    });

    let mut first_retry_ctx = ctx();
    first_retry_ctx.fresh_id = "rb-2".to_string();
    let effects = step(&mut state, Event::Invoke(Action::Retry), &first_retry_ctx).unwrap();
    assert_eq!(
        effects,
        vec![Effect::RollBack {
            operation_id: "rb-2".to_string(),
            failed_operation_id: "op-1".to_string()
        }]
    );
    assert_eq!(state.operation.as_ref().unwrap().id, "op-1");
    assert_eq!(
        state.operation.as_ref().unwrap().roll_back_id,
        Some("rb-2".to_string())
    );

    // That second attempt also fails and is retried again. The helper's
    // rollback.json was never touched by either roll back attempt, so the
    // failed ID it still expects is the original activation ID, not "rb-2".
    state.phase = Phase::Failed;
    state.failure = Some(Failure {
        stage: FailureStage::RollBack,
        message: "second failure".to_string(),
        log: Vec::new(),
    });
    let mut second_retry_ctx = ctx();
    second_retry_ctx.fresh_id = "rb-3".to_string();
    let effects = step(&mut state, Event::Invoke(Action::Retry), &second_retry_ctx).unwrap();
    assert_eq!(
        effects,
        vec![Effect::RollBack {
            operation_id: "rb-3".to_string(),
            failed_operation_id: "op-1".to_string()
        }]
    );
    assert_eq!(state.operation.as_ref().unwrap().id, "op-1");
    assert_eq!(
        state.operation.as_ref().unwrap().roll_back_id,
        Some("rb-3".to_string())
    );
}

#[test]
fn retry_from_failed_authorize_clears_any_existing_roll_back_id() {
    let mut state = base_state();
    state.phase = Phase::Failed;
    state.operation = Some(Operation {
        toplevel: Some("/nix/store/new".to_string()),
        roll_back_id: Some("stale-rb".to_string()),
        ..operation()
    });
    state.failure = Some(Failure {
        stage: FailureStage::Authorize,
        message: "e".to_string(),
        log: Vec::new(),
    });
    let _ = step(&mut state, Event::Invoke(Action::Retry), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Activating);
    assert_eq!(state.operation.as_ref().unwrap().id, "fresh-1");
    assert_eq!(state.operation.as_ref().unwrap().roll_back_id, None);
}

#[test]
fn restart_action_from_done_when_required_reboots() {
    let mut state = base_state();
    state.phase = Phase::Done;
    state.restart_required = true;
    let effects = step(&mut state, Event::Invoke(Action::Restart), &ctx()).unwrap();
    assert_eq!(effects, vec![Effect::Reboot]);
    assert_eq!(state.phase, Phase::Done);
}

#[test]
fn restart_action_invalid_when_not_required() {
    let mut state = base_state();
    state.phase = Phase::Done;
    state.restart_required = false;
    let result = step(&mut state, Event::Invoke(Action::Restart), &ctx());
    assert_eq!(result, Err(InvalidAction(Action::Restart)));
}

#[test]
fn close_action_from_done_goes_idle() {
    let mut state = base_state();
    state.phase = Phase::Done;
    state.popup = Popup::Show;
    let effects = step(&mut state, Event::Invoke(Action::Close), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Idle);
    assert_eq!(state.popup, Popup::None);
    assert!(effects.contains(&Effect::CloseNotification));
    assert!(effects.contains(&Effect::RemoveOutLink));
}

#[test]
fn close_action_from_failed_goes_idle() {
    let mut state = base_state();
    state.phase = Phase::Failed;
    state.failure = Some(Failure {
        stage: FailureStage::Build,
        message: "e".to_string(),
        log: Vec::new(),
    });
    let _ = step(&mut state, Event::Invoke(Action::Close), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Idle);
}

#[test]
fn tick_at_next_check_from_done_with_popup_none_goes_idle_and_checks() {
    let mut state = base_state();
    state.phase = Phase::Done;
    state.popup = Popup::None;
    state.next_check = 1;
    let effects = step(&mut state, Event::Tick, &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Idle);
    assert_eq!(
        effects,
        vec![
            Effect::ReadGenerations,
            Effect::Check {
                assume_revision: None
            }
        ]
    );
}

#[test]
fn tick_at_next_check_from_done_with_popup_open_is_a_no_op() {
    let mut state = base_state();
    state.phase = Phase::Done;
    state.popup = Popup::Show;
    state.next_check = 1;
    let effects = step(&mut state, Event::Tick, &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Done);
    assert_eq!(effects, Vec::<Effect>::new());
}

#[test]
fn tick_at_next_check_from_failed_with_popup_none_stays_failed_and_holds() {
    let mut state = base_state();
    state.phase = Phase::Failed;
    state.popup = Popup::None;
    state.next_check = 1;
    let context = ctx();
    let effects = step(&mut state, Event::Tick, &context).unwrap();
    assert_eq!(state.phase, Phase::Failed);
    assert_eq!(state.popup, Popup::Held);
    assert_eq!(state.next_check, context.now + context.interval_seconds);
    assert!(effects.contains(&Effect::ProbeFullscreen));
}

// --- show / hide / invalid -------------------------------------------------

#[test]
fn show_action_sets_popup_show_and_focus_from_any_phase() {
    let mut state = base_state();
    state.phase = Phase::Blocked;
    let effects = step(&mut state, Event::Invoke(Action::Show), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Blocked);
    assert_eq!(state.popup, Popup::Show);
    assert!(state.focus);
    assert_eq!(effects, vec![Effect::OpenApp]);
}

#[test]
fn hide_action_sets_popup_none_and_changes_nothing_else() {
    let mut state = base_state();
    state.phase = Phase::Available;
    state.popup = Popup::Show;
    state.target = Some(target());
    state.relation = Relation::Behind;
    let before_phase = state.phase;
    let before_target = state.target.clone();
    let before_relation = state.relation;
    let effects = step(&mut state, Event::Invoke(Action::Hide), &ctx()).unwrap();
    assert_eq!(state.popup, Popup::None);
    assert!(!state.focus);
    assert_eq!(state.phase, before_phase);
    assert_eq!(state.target, before_target);
    assert_eq!(state.relation, before_relation);
    assert_eq!(effects, Vec::<Effect>::new());
}

#[test]
fn hide_with_panel_ui_closes_the_panel_only_when_popup_was_shown() {
    let mut state = base_state();
    state.phase = Phase::Available;
    state.popup = Popup::Show;
    let mut context = ctx();
    context.ui = Ui::Panel;
    let effects = step(&mut state, Event::Invoke(Action::Hide), &context).unwrap();
    assert_eq!(effects, vec![Effect::ClosePanel]);

    // A popup that was already none emits nothing further.
    let mut other = base_state();
    other.phase = Phase::Available;
    other.popup = Popup::None;
    let effects = step(&mut other, Event::Invoke(Action::Hide), &context).unwrap();
    assert_eq!(effects, Vec::<Effect>::new());
}

#[test]
fn invalid_action_combo_returns_err_and_leaves_state_unchanged() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    let before = state.clone();
    let result = step(&mut state, Event::Invoke(Action::Cancel), &ctx());
    assert_eq!(result, Err(InvalidAction(Action::Cancel)));
    assert_eq!(state, before);
}

#[test]
fn update_clean_invalid_in_blocked() {
    let mut state = base_state();
    state.phase = Phase::Blocked;
    let before = state.clone();
    let result = step(&mut state, Event::Invoke(Action::UpdateClean(5)), &ctx());
    assert_eq!(result, Err(InvalidAction(Action::UpdateClean(5))));
    assert_eq!(state, before);
}

// --- Generations and clean-up ---------------------------------------------

#[test]
fn update_clean_action_from_available_starts_cleaning_with_then_update() {
    let mut state = base_state();
    state.phase = Phase::Available;
    state.target = Some(target());
    let effects = step(&mut state, Event::Invoke(Action::UpdateClean(5)), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Cleaning);
    assert!(state.awaiting_password);
    assert_eq!(
        state.cleanup_run,
        Some(CleanupRun {
            operation_id: "fresh-1".to_string(),
            keep: 5,
            then_update: true
        })
    );
    assert_eq!(
        effects,
        vec![
            Effect::RemoveOutLink,
            Effect::Clean {
                operation_id: "fresh-1".to_string(),
                keep: 5
            }
        ]
    );
}

#[test]
fn clean_action_from_blocked_starts_cleaning_without_then_update() {
    let mut state = base_state();
    state.phase = Phase::Blocked;
    let effects = step(&mut state, Event::Invoke(Action::Clean(3)), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Cleaning);
    assert!(!state.cleanup_run.as_ref().unwrap().then_update);
    assert_eq!(
        effects,
        vec![
            Effect::RemoveOutLink,
            Effect::Clean {
                operation_id: "fresh-1".to_string(),
                keep: 3
            }
        ]
    );
}

#[test]
fn activation_started_while_cleaning_clears_awaiting_password() {
    let mut state = base_state();
    state.phase = Phase::Cleaning;
    state.awaiting_password = true;
    let _ = step(&mut state, Event::ActivationStarted, &ctx()).unwrap();
    assert!(!state.awaiting_password);
}

#[test]
fn cleanup_progress_event_sets_progress_text_at_zero_percent() {
    let mut state = base_state();
    state.phase = Phase::Cleaning;
    let _ = step(
        &mut state,
        Event::CleanupProgress("Deleting unused packages".to_string()),
        &ctx(),
    )
    .unwrap();
    assert_eq!(
        state.progress,
        Some(Progress {
            percent: 0,
            text: "Deleting unused packages".to_string()
        })
    );
}

#[test]
fn cleaning_cleaned_with_then_update_continues_into_building() {
    let mut state = base_state();
    state.phase = Phase::Cleaning;
    state.target = Some(target());
    state.cleanup_run = Some(CleanupRun {
        operation_id: "op-1".to_string(),
        keep: 5,
        then_update: true,
    });
    let mut report = activation_report(ActivationOutcome::Cleaned, false);
    report.removed = 4;
    report.freed = Some("2 GiB".to_string());
    let effects = step(
        &mut state,
        Event::ActivationReported {
            report: Some(report),
            current_toplevel: String::new(),
            restart_required: false,
        },
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Building);
    assert_eq!(
        state.last_cleanup,
        Some(CleanupResult {
            removed: 4,
            freed: Some("2 GiB".to_string())
        })
    );
    assert_eq!(state.cleanup_run, None);
    assert!(effects.contains(&Effect::ReadGenerations));
    assert!(effects.contains(&Effect::Build {
        target: "abc123".to_string()
    }));
}

#[test]
fn cleaning_not_needed_with_then_update_continues_into_building() {
    let mut state = base_state();
    state.phase = Phase::Cleaning;
    state.target = Some(target());
    state.cleanup_run = Some(CleanupRun {
        operation_id: "op-1".to_string(),
        keep: 5,
        then_update: true,
    });
    let effects = step(&mut state, Event::CleanupNotNeeded, &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Building);
    assert_eq!(
        state.last_cleanup,
        Some(CleanupResult {
            removed: 0,
            freed: None
        })
    );
    assert!(effects.contains(&Effect::ReadGenerations));
}

#[test]
fn cleaning_cleaned_without_then_update_goes_available_when_behind() {
    let mut state = base_state();
    state.phase = Phase::Cleaning;
    state.relation = Relation::Behind;
    state.cleanup_run = Some(CleanupRun {
        operation_id: "op-1".to_string(),
        keep: 5,
        then_update: false,
    });
    let mut report = activation_report(ActivationOutcome::Cleaned, false);
    report.removed = 2;
    let _ = step(
        &mut state,
        Event::ActivationReported {
            report: Some(report),
            current_toplevel: String::new(),
            restart_required: false,
        },
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Available);
}

#[test]
fn cleaning_cleaned_without_then_update_goes_idle_when_not_behind() {
    let mut state = base_state();
    state.phase = Phase::Cleaning;
    state.relation = Relation::UpToDate;
    state.cleanup_run = Some(CleanupRun {
        operation_id: "op-1".to_string(),
        keep: 5,
        then_update: false,
    });
    let report = activation_report(ActivationOutcome::Cleaned, false);
    let _ = step(
        &mut state,
        Event::ActivationReported {
            report: Some(report),
            current_toplevel: String::new(),
            restart_required: false,
        },
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Idle);
}

#[test]
fn cleaning_refused_goes_failed_clean_and_reads_generations() {
    let mut state = base_state();
    state.phase = Phase::Cleaning;
    state.cleanup_run = Some(CleanupRun {
        operation_id: "op-1".to_string(),
        keep: 5,
        then_update: false,
    });
    let mut context = ctx();
    context.ui = Ui::Panel;
    let effects = step(
        &mut state,
        Event::ActivationRefused {
            message: "no agent".to_string(),
            no_agent: true,
        },
        &context,
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Failed);
    assert_eq!(state.failure.as_ref().unwrap().stage, FailureStage::Clean);
    assert!(state.password_agent);
    assert!(effects.contains(&Effect::ReadGenerations));
}

#[test]
fn cleaning_report_failed_goes_failed_clean() {
    let mut state = base_state();
    state.phase = Phase::Cleaning;
    state.cleanup_run = Some(CleanupRun {
        operation_id: "op-1".to_string(),
        keep: 5,
        then_update: false,
    });
    let report = activation_report(ActivationOutcome::Failed, false);
    let effects = step(
        &mut state,
        Event::ActivationReported {
            report: Some(report),
            current_toplevel: String::new(),
            restart_required: false,
        },
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Failed);
    assert_eq!(state.failure.as_ref().unwrap().stage, FailureStage::Clean);
    assert!(effects.contains(&Effect::ReadGenerations));
}

#[test]
fn cleaning_report_missing_goes_failed_clean() {
    let mut state = base_state();
    state.phase = Phase::Cleaning;
    state.cleanup_run = Some(CleanupRun {
        operation_id: "op-1".to_string(),
        keep: 5,
        then_update: false,
    });
    let _ = step(
        &mut state,
        Event::ActivationReported {
            report: None,
            current_toplevel: String::new(),
            restart_required: false,
        },
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Failed);
    assert_eq!(state.failure.as_ref().unwrap().stage, FailureStage::Clean);
}

#[test]
fn retry_from_failed_clean_uses_a_new_operation_id() {
    let mut state = base_state();
    state.phase = Phase::Failed;
    state.cleanup_run = Some(CleanupRun {
        operation_id: "op-1".to_string(),
        keep: 5,
        then_update: false,
    });
    state.failure = Some(Failure {
        stage: FailureStage::Clean,
        message: "e".to_string(),
        log: Vec::new(),
    });
    let effects = step(&mut state, Event::Invoke(Action::Retry), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Cleaning);
    assert_eq!(state.cleanup_run.as_ref().unwrap().operation_id, "fresh-1");
    assert_eq!(
        effects,
        vec![Effect::Clean {
            operation_id: "fresh-1".to_string(),
            keep: 5
        }]
    );
}

#[test]
fn skip_clean_from_failed_clean_then_update_starts_update() {
    let mut state = base_state();
    state.phase = Phase::Failed;
    state.target = Some(target());
    state.cleanup_run = Some(CleanupRun {
        operation_id: "op-1".to_string(),
        keep: 5,
        then_update: true,
    });
    state.failure = Some(Failure {
        stage: FailureStage::Clean,
        message: "e".to_string(),
        log: Vec::new(),
    });
    let effects = step(&mut state, Event::Invoke(Action::SkipClean), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Building);
    assert_eq!(state.cleanup_run, None);
    assert_eq!(state.failure, None);
    assert_eq!(
        effects,
        vec![Effect::Build {
            target: "abc123".to_string()
        }]
    );
}

#[test]
fn skip_clean_invalid_without_then_update() {
    let mut state = base_state();
    state.phase = Phase::Failed;
    state.cleanup_run = Some(CleanupRun {
        operation_id: "op-1".to_string(),
        keep: 5,
        then_update: false,
    });
    state.failure = Some(Failure {
        stage: FailureStage::Clean,
        message: "e".to_string(),
        log: Vec::new(),
    });
    let result = step(&mut state, Event::Invoke(Action::SkipClean), &ctx());
    assert_eq!(result, Err(InvalidAction(Action::SkipClean)));
}

#[test]
fn generations_read_sets_generations_in_any_phase() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    let set = GenerationSet {
        generations: vec![Generation {
            number: 1,
            toplevel: "/nix/store/a".to_string(),
            created: None,
        }],
        protected: Vec::new(),
    };
    let effects = step(
        &mut state,
        Event::GenerationsRead(Some(set.clone())),
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.generations, Some(set));
    assert_eq!(effects, Vec::<Effect>::new());
}

// --- Setup and identification ----------------------------------------

#[test]
fn started_without_selection_not_preset_goes_setup_held() {
    let mut state = State {
        boot_id: "boot-1".to_string(),
        ..Default::default()
    };
    let effects = step(&mut state, Event::Started, &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Setup);
    assert!(state.setup.busy);
    assert_eq!(state.popup, Popup::Held);
    assert!(effects.contains(&Effect::FindFolders));
    assert!(effects.contains(&Effect::ProbeFullscreen));
}

#[test]
fn started_without_selection_preset_goes_setup_checking_quietly() {
    let mut state = State {
        boot_id: "boot-1".to_string(),
        ..Default::default()
    };
    let mut context = ctx();
    context.preset = true;
    let effects = step(&mut state, Event::Started, &context).unwrap();
    assert_eq!(state.phase, Phase::Setup);
    assert!(state.setup.busy);
    assert_eq!(state.popup, Popup::None);
    assert_eq!(
        effects,
        vec![
            Effect::ReadGenerations,
            Effect::CheckFolder {
                path: String::new(),
                configuration: String::new()
            }
        ]
    );
}

#[test]
fn started_from_setup_with_valid_selection_goes_idle() {
    let mut state = base_state();
    state.phase = Phase::Setup;
    let _ = step(&mut state, Event::Started, &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Idle);
}

#[test]
fn folders_found_while_setup_clears_busy() {
    let mut state = base_state();
    state.phase = Phase::Setup;
    state.setup.busy = true;
    let _ = step(
        &mut state,
        Event::FoldersFound(vec!["/etc/nixos".to_string()]),
        &ctx(),
    )
    .unwrap();
    assert!(!state.setup.busy);
    assert_eq!(state.setup.folders, vec!["/etc/nixos".to_string()]);
}

#[test]
fn choose_while_setup_not_busy_checks_the_folder() {
    let mut state = base_state();
    state.phase = Phase::Setup;
    state.setup.busy = false;
    let effects = step(
        &mut state,
        Event::Choose {
            path: "/etc/nixos".to_string(),
            configuration: String::new(),
        },
        &ctx(),
    )
    .unwrap();
    assert!(state.setup.busy);
    assert_eq!(
        effects,
        vec![Effect::CheckFolder {
            path: "/etc/nixos".to_string(),
            configuration: String::new()
        }]
    );
}

#[test]
fn choose_with_a_path_while_preset_is_invalid() {
    let mut state = base_state();
    state.phase = Phase::Setup;
    state.setup.busy = false;
    let mut context = ctx();
    context.preset = true;
    let result = step(
        &mut state,
        Event::Choose {
            path: "/etc/nixos".to_string(),
            configuration: String::new(),
        },
        &context,
    );
    assert_eq!(result, Err(InvalidAction(Action::Setup)));
}

#[test]
fn choose_while_busy_is_invalid() {
    let mut state = base_state();
    state.phase = Phase::Setup;
    state.setup.busy = true;
    let result = step(
        &mut state,
        Event::Choose {
            path: "/etc/nixos".to_string(),
            configuration: String::new(),
        },
        &ctx(),
    );
    assert_eq!(result, Err(InvalidAction(Action::Setup)));
}

#[test]
fn setup_checked_ready_goes_idle_and_checks() {
    let mut state = base_state();
    state.phase = Phase::Setup;
    state.popup = Popup::Show;
    let new_selection = Selection {
        configuration: "other-host".to_string(),
        ..selection()
    };
    let effects = step(
        &mut state,
        Event::SetupChecked(Ok(SetupOutcome::Ready(new_selection.clone()))),
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Idle);
    assert_eq!(state.selection, Some(new_selection));
    assert_eq!(state.target, None);
    assert_eq!(state.relation, Relation::Unchecked);
    assert_eq!(state.popup, Popup::Show);
    assert_eq!(
        effects,
        vec![
            Effect::ReadGenerations,
            Effect::Check {
                assume_revision: None
            }
        ]
    );
}

#[test]
fn setup_checked_pick_configuration_stores_names_and_holds() {
    let mut state = base_state();
    state.phase = Phase::Setup;
    state.setup.busy = true;
    state.popup = Popup::None;
    let effects = step(
        &mut state,
        Event::SetupChecked(Ok(SetupOutcome::PickConfiguration {
            path: "/etc/nixos".to_string(),
            names: vec!["host-a".to_string(), "host-b".to_string()],
        })),
        &ctx(),
    )
    .unwrap();
    assert!(!state.setup.busy);
    assert_eq!(state.setup.path, "/etc/nixos");
    assert_eq!(
        state.setup.configurations,
        vec!["host-a".to_string(), "host-b".to_string()]
    );
    assert_eq!(state.popup, Popup::Held);
    assert!(effects.contains(&Effect::ProbeFullscreen));
}

#[test]
fn setup_checked_invalid_stores_error_and_holds() {
    let mut state = base_state();
    state.phase = Phase::Setup;
    state.setup.busy = true;
    let _ = step(
        &mut state,
        Event::SetupChecked(Err(SetupError::Invalid("not a folder".to_string()))),
        &ctx(),
    )
    .unwrap();
    assert!(!state.setup.busy);
    assert_eq!(state.setup.error, Some("not a folder".to_string()));
}

#[test]
fn setup_checked_offline_not_preset_stores_error_without_effects() {
    let mut state = base_state();
    state.phase = Phase::Setup;
    state.setup.busy = true;
    let effects = step(
        &mut state,
        Event::SetupChecked(Err(SetupError::Offline("no network".to_string()))),
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.setup.error, Some("no network".to_string()));
    assert_eq!(state.last_check_error, None);
    assert_eq!(effects, Vec::<Effect>::new());
}

#[test]
fn setup_checked_offline_preset_sets_last_check_error_and_delay() {
    let mut state = base_state();
    state.phase = Phase::Setup;
    state.setup.busy = true;
    let mut context = ctx();
    context.preset = true;
    let _ = step(
        &mut state,
        Event::SetupChecked(Err(SetupError::Offline("no network".to_string()))),
        &context,
    )
    .unwrap();
    assert_eq!(state.last_check_error, Some("no network".to_string()));
    assert_eq!(state.setup.error, None);
    assert_eq!(state.next_check, context.now + 900);
}

#[test]
fn tick_in_preset_setup_retries_check_folder() {
    let mut state = base_state();
    state.phase = Phase::Setup;
    state.next_check = 1;
    let mut context = ctx();
    context.preset = true;
    let effects = step(&mut state, Event::Tick, &context).unwrap();
    assert!(state.setup.busy);
    assert_eq!(
        effects,
        vec![Effect::CheckFolder {
            path: String::new(),
            configuration: String::new()
        }]
    );
}

#[test]
fn tick_in_preset_setup_does_not_retry_while_an_error_is_pending() {
    let mut state = base_state();
    state.phase = Phase::Setup;
    state.next_check = 1;
    state.setup.error = Some("offline".to_string());
    let mut context = ctx();
    context.preset = true;
    let effects = step(&mut state, Event::Tick, &context).unwrap();
    assert_eq!(effects, Vec::<Effect>::new());
}

#[test]
fn setup_action_from_idle_opens_setup_with_shown_popup() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    state.target = Some(target());
    let effects = step(&mut state, Event::Invoke(Action::Setup), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Setup);
    assert!(state.setup.busy);
    assert_eq!(state.target, None);
    assert_eq!(state.popup, Popup::Show);
    assert!(state.focus);
    assert_eq!(effects, vec![Effect::FindFolders, Effect::OpenApp]);
}

#[test]
fn setup_action_invalid_when_preset() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    let mut context = ctx();
    context.preset = true;
    let result = step(&mut state, Event::Invoke(Action::Setup), &context);
    assert_eq!(result, Err(InvalidAction(Action::Setup)));
}

#[test]
fn choose_action_from_idle_not_preset_goes_setup_and_keeps_popup() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    state.popup = Popup::None;
    let effects = step(
        &mut state,
        Event::Choose {
            path: "/home/user/dotfiles".to_string(),
            configuration: String::new(),
        },
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Setup);
    assert_eq!(state.popup, Popup::None);
    assert_eq!(
        effects,
        vec![Effect::CheckFolder {
            path: "/home/user/dotfiles".to_string(),
            configuration: String::new()
        }]
    );
}

#[test]
fn choose_action_from_idle_invalid_when_preset() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    let mut context = ctx();
    context.preset = true;
    let result = step(
        &mut state,
        Event::Choose {
            path: "/home/user/dotfiles".to_string(),
            configuration: String::new(),
        },
        &context,
    );
    assert_eq!(result, Err(InvalidAction(Action::Setup)));
}

#[test]
fn hide_while_setup_with_valid_selection_goes_idle() {
    let mut state = base_state();
    state.phase = Phase::Setup;
    state.popup = Popup::Held;
    let _ = step(&mut state, Event::Invoke(Action::Hide), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Idle);
    assert_eq!(state.popup, Popup::None);
}

#[test]
fn hide_while_setup_without_valid_selection_stays_in_setup() {
    let mut state = State {
        boot_id: "boot-1".to_string(),
        phase: Phase::Setup,
        popup: Popup::Held,
        ..Default::default()
    };
    let _ = step(&mut state, Event::Invoke(Action::Hide), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Setup);
    assert_eq!(state.popup, Popup::None);
}

// --- Recovery on Event::Started -------------------------------------------

#[test]
fn recovery_idle_is_kept_and_roll_back_available_survives_a_reboot() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    state.boot_id = "old-boot".to_string();
    state.operation = Some(Operation {
        roll_back_available: true,
        recorded_id: Some("op-A".to_string()),
        ..operation()
    });
    let _ = step(&mut state, Event::Started, &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Idle);
    // roll_back_available and recorded_id are no longer cleared by a
    // reboot, but the migration onto `rollback` only runs on the same
    // boot, since the helper's own record would be gone after one.
    assert!(state.operation.as_ref().unwrap().roll_back_available);
    assert_eq!(
        state.operation.as_ref().unwrap().recorded_id,
        Some("op-A".to_string())
    );
    assert_eq!(state.rollback, None);
}

#[test]
fn recovery_idle_same_boot_keeps_roll_back_available() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    state.boot_id = "boot-1".to_string();
    state.operation = Some(Operation {
        roll_back_available: true,
        ..operation()
    });
    let _ = step(&mut state, Event::Started, &ctx()).unwrap();
    assert!(state.operation.as_ref().unwrap().roll_back_available);
}

#[test]
fn recovery_preparing_becomes_available_with_held_popup() {
    let mut state = base_state();
    state.phase = Phase::Preparing;
    state.target = Some(target());
    state.popup = Popup::None;
    let effects = step(&mut state, Event::Started, &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Available);
    assert_eq!(state.popup, Popup::Held);
    assert!(effects.contains(&Effect::ProbeFullscreen));
    // Nothing was switched, so the same target is offered again.
    assert_eq!(state.target, Some(target()));
    assert!(step(&mut state.clone(), Event::Invoke(Action::Update), &ctx()).is_ok());
}

#[test]
fn recovery_building_becomes_available_with_held_popup() {
    let mut state = base_state();
    state.phase = Phase::Building;
    state.target = Some(target());
    let _ = step(&mut state, Event::Started, &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Available);
    // Nothing was switched, so the same target is offered again.
    assert_eq!(state.target, Some(target()));
    assert!(step(&mut state.clone(), Event::Invoke(Action::Update), &ctx()).is_ok());
}

#[test]
fn recovery_activating_polls_the_operation() {
    let mut state = base_state();
    state.phase = Phase::Activating;
    state.operation = Some(operation());
    let effects = step(&mut state, Event::Started, &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Activating);
    assert!(effects.contains(&Effect::PollActivation {
        operation_id: "op-1".to_string()
    }));
}

#[test]
fn recovery_rolling_back_polls_the_operation() {
    let mut state = base_state();
    state.phase = Phase::RollingBack;
    state.operation = Some(Operation {
        roll_back_id: Some("rb-1".to_string()),
        ..operation()
    });
    let effects = step(&mut state, Event::Started, &ctx()).unwrap();
    assert_eq!(state.phase, Phase::RollingBack);
    // Recovery must poll the roll back's own ID, not the activation's.
    assert!(effects.contains(&Effect::PollActivation {
        operation_id: "rb-1".to_string()
    }));
    assert!(!effects.contains(&Effect::PollActivation {
        operation_id: "op-1".to_string()
    }));
}

#[test]
fn recovery_done_is_kept_in_the_same_boot() {
    let mut state = base_state();
    state.phase = Phase::Done;
    state.boot_id = "boot-1".to_string();
    let _ = step(&mut state, Event::Started, &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Done);
}

#[test]
fn recovery_done_becomes_idle_after_a_reboot() {
    let mut state = base_state();
    state.phase = Phase::Done;
    state.boot_id = "old-boot".to_string();
    let _ = step(&mut state, Event::Started, &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Idle);
}

#[test]
fn recovery_cleaning_same_boot_polls_the_operation() {
    let mut state = base_state();
    state.phase = Phase::Cleaning;
    state.boot_id = "boot-1".to_string();
    state.cleanup_run = Some(CleanupRun {
        operation_id: "clean-op".to_string(),
        keep: 5,
        then_update: false,
    });
    let effects = step(&mut state, Event::Started, &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Cleaning);
    assert!(effects.contains(&Effect::PollActivation {
        operation_id: "clean-op".to_string()
    }));
}

#[test]
fn recovery_cleaning_after_reboot_becomes_available_when_a_target_exists() {
    let mut state = base_state();
    state.phase = Phase::Cleaning;
    state.boot_id = "old-boot".to_string();
    state.target = Some(target());
    let _ = step(&mut state, Event::Started, &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Available);
    assert_eq!(state.popup, Popup::Held);
}

#[test]
fn recovery_cleaning_after_reboot_becomes_idle_without_a_target() {
    let mut state = base_state();
    state.phase = Phase::Cleaning;
    state.boot_id = "old-boot".to_string();
    state.target = None;
    let _ = step(&mut state, Event::Started, &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Idle);
}

#[test]
fn started_sets_next_check_to_at_most_sixty_seconds_ahead() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    state.next_check = 999_999;
    let context = ctx();
    let _ = step(&mut state, Event::Started, &context).unwrap();
    assert_eq!(state.next_check, context.now + 60);
}

#[test]
fn started_with_popup_show_emits_ensure_app() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    state.popup = Popup::Show;
    let effects = step(&mut state, Event::Started, &ctx()).unwrap();
    assert!(effects.contains(&Effect::EnsureApp));
}

#[test]
fn started_with_popup_none_and_panel_ui_emits_close_panel() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    state.popup = Popup::None;
    let mut context = ctx();
    context.ui = Ui::Panel;
    let effects = step(&mut state, Event::Started, &context).unwrap();
    assert!(effects.contains(&Effect::ClosePanel));
}

#[test]
fn started_clears_pending_boot_and_restart_required_after_a_reboot() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    state.boot_id = "old-boot".to_string();
    state.pending_boot = Some(PendingBoot {
        boot_id: "old-boot".to_string(),
        revision: "x".to_string(),
    });
    state.restart_required = true;
    let _ = step(&mut state, Event::Started, &ctx()).unwrap();
    assert_eq!(state.pending_boot, None);
    assert!(!state.restart_required);
}

// --- Fullscreen and notifications -----------------------------------------

#[test]
fn fullscreen_inactive_while_held_opens_popup_show() {
    let mut state = base_state();
    state.phase = Phase::Available;
    state.popup = Popup::Held;
    let effects = step(&mut state, Event::Fullscreen(Fullscreen::Inactive), &ctx()).unwrap();
    assert_eq!(state.popup, Popup::Show);
    assert_eq!(effects, vec![Effect::OpenApp]);
}

#[test]
fn fullscreen_active_keeps_the_popup_held() {
    let mut state = base_state();
    state.phase = Phase::Available;
    state.popup = Popup::Held;
    let effects = step(&mut state, Event::Fullscreen(Fullscreen::Active), &ctx()).unwrap();
    assert_eq!(state.popup, Popup::Held);
    assert_eq!(effects, Vec::<Effect>::new());
}

#[test]
fn fullscreen_unknown_sends_notify_once() {
    let mut state = base_state();
    state.phase = Phase::Available;
    state.popup = Popup::Held;
    let effects = step(&mut state, Event::Fullscreen(Fullscreen::Unknown), &ctx()).unwrap();
    assert!(matches!(effects.as_slice(), [Effect::Notify { .. }]));
    assert!(state.notified);

    // A second, still-unknown probe does not notify again.
    let effects = step(&mut state, Event::Fullscreen(Fullscreen::Unknown), &ctx()).unwrap();
    assert_eq!(effects, Vec::<Effect>::new());
}

#[test]
fn fullscreen_no_desktop_while_held_stays_held() {
    let mut state = base_state();
    state.phase = Phase::Available;
    state.popup = Popup::Held;
    let effects = step(&mut state, Event::Fullscreen(Fullscreen::NoDesktop), &ctx()).unwrap();
    assert_eq!(state.popup, Popup::Held);
    assert_eq!(effects, Vec::<Effect>::new());
}

#[test]
fn fullscreen_no_desktop_while_popup_shown_falls_back_to_held() {
    let mut state = base_state();
    state.phase = Phase::Available;
    state.target = Some(target());
    state.popup = Popup::Show;
    state.focus = true;
    state.notified = true;
    let effects = step(&mut state, Event::Fullscreen(Fullscreen::NoDesktop), &ctx()).unwrap();
    assert_eq!(state.popup, Popup::Held);
    assert!(!state.notified);
    // Phase, target and focus are left exactly as they were.
    assert_eq!(state.phase, Phase::Available);
    assert_eq!(state.target, Some(target()));
    assert!(state.focus);
    // No ClosePanel: this is not the usual show-to-none close.
    assert_eq!(effects, Vec::<Effect>::new());
}

#[test]
fn fullscreen_other_values_while_popup_shown_do_nothing() {
    for fullscreen in [
        Fullscreen::Inactive,
        Fullscreen::Active,
        Fullscreen::Unknown,
    ] {
        let mut state = base_state();
        state.phase = Phase::Available;
        state.popup = Popup::Show;
        let effects = step(&mut state, Event::Fullscreen(fullscreen), &ctx()).unwrap();
        assert_eq!(state.popup, Popup::Show);
        assert_eq!(effects, Vec::<Effect>::new());
    }
}

#[test]
fn reboot_with_popup_show_recovers_via_no_desktop_then_opens_or_notifies() {
    let mut state = base_state();
    state.phase = Phase::Available;
    state.target = Some(target());
    state.popup = Popup::Show;
    state.boot_id = "old-boot".to_string();
    let context = ctx();

    // The daemon starts with default.target, before any desktop exists:
    // EnsureApp alone cannot open anything yet.
    let effects = step(&mut state, Event::Started, &context).unwrap();
    assert_eq!(state.phase, Phase::Available);
    assert_eq!(state.popup, Popup::Show);
    assert_eq!(effects, vec![Effect::ReadGenerations, Effect::EnsureApp]);

    // The daemon finds no desktop and sends this instead of trying to open it.
    let effects = step(
        &mut state,
        Event::Fullscreen(Fullscreen::NoDesktop),
        &context,
    )
    .unwrap();
    assert_eq!(state.popup, Popup::Held);
    assert_eq!(state.phase, Phase::Available);
    assert_eq!(state.target, Some(target()));
    assert_eq!(effects, Vec::<Effect>::new());

    // From held, the desktop answering opens it once.
    let mut after_inactive = state.clone();
    let effects = step(
        &mut after_inactive,
        Event::Fullscreen(Fullscreen::Inactive),
        &context,
    )
    .unwrap();
    assert_eq!(after_inactive.popup, Popup::Show);
    assert_eq!(effects, vec![Effect::OpenApp]);

    // Or an unclassifiable desktop sends one notification instead.
    let mut after_unknown = state.clone();
    let effects = step(
        &mut after_unknown,
        Event::Fullscreen(Fullscreen::Unknown),
        &context,
    )
    .unwrap();
    assert!(matches!(effects.as_slice(), [Effect::Notify { .. }]));
    assert!(after_unknown.notified);
}

#[test]
fn snoozed_after_reboot_stays_quiet_until_the_snooze_ends_then_checks() {
    let mut state = base_state();
    state.phase = Phase::Available;
    state.boot_id = "old-boot".to_string();
    state.snoozed_until = Some(50_000);
    // Already "due" by the old next_check alone, to prove the snooze wins.
    state.next_check = 999;
    let context = ctx();
    let _ = step(&mut state, Event::Started, &context).unwrap();
    assert_eq!(state.phase, Phase::Available);
    // next_check is only ever clamped down by Started, so it stays due...
    assert!(state.next_check <= context.now);
    assert_eq!(state.snoozed_until, Some(50_000));

    // ...yet the still-running snooze still keeps a tick quiet.
    let effects = step(&mut state, Event::Tick, &context).unwrap();
    assert_eq!(effects, Vec::<Effect>::new());
    assert_eq!(state.snoozed_until, Some(50_000));

    let mut later = context.clone();
    later.now = 50_000;
    let effects = step(&mut state, Event::Tick, &later).unwrap();
    assert_eq!(state.snoozed_until, None);
    assert_eq!(
        effects,
        vec![
            Effect::ReadGenerations,
            Effect::Check {
                assume_revision: None
            }
        ]
    );
}

#[test]
fn check_resends_notify_when_still_behind_and_already_notified() {
    let mut state = base_state();
    state.phase = Phase::Available;
    state.target = Some(target());
    state.popup = Popup::Held;
    state.notified = true;
    let report = CheckReport {
        running: flake_updater_contracts::status::RunningSystem {
            toplevel: "/nix/store/x".to_string(),
            revision: Some("old".to_string()),
            dirty: false,
        },
        relation: Relation::Behind,
        target: Some(target()),
        blocker: None,
        identified: None,
        searched: None,
    };
    let effects = step(&mut state, Event::CheckFinished(Ok(report)), &ctx()).unwrap();
    assert!(matches!(effects.as_slice(), [Effect::Notify { .. }]));
    assert_eq!(state.popup, Popup::Held);
}

#[test]
fn test_and_switch_notifications_have_exact_text() {
    fn notify_text_for(mut state: State) -> (String, String) {
        state.popup = Popup::Held;
        state.notified = false;
        let effects = step(&mut state, Event::Fullscreen(Fullscreen::Unknown), &ctx()).unwrap();
        let Some(Effect::Notify { title, body }) = effects.into_iter().next() else {
            panic!("expected a Notify effect");
        };
        (title, body)
    }

    let mut test_passed = local_state();
    test_passed.phase = Phase::Done;
    test_passed.operation = Some(Operation {
        kind: OperationKind::Test,
        ..operation()
    });
    assert_eq!(
        notify_text_for(test_passed),
        (
            "Test passed".to_string(),
            "Your local changes can be installed.".to_string()
        )
    );

    let mut test_failed = local_state();
    test_failed.phase = Phase::Failed;
    test_failed.operation = Some(Operation {
        kind: OperationKind::Test,
        ..operation()
    });
    assert_eq!(
        notify_text_for(test_failed),
        (
            "Test failed".to_string(),
            "The test of your local changes failed.".to_string()
        )
    );

    let mut switch_done = local_state();
    switch_done.phase = Phase::Done;
    switch_done.operation = Some(Operation {
        kind: OperationKind::Switch,
        ..operation()
    });
    assert_eq!(
        notify_text_for(switch_done),
        (
            "Changes installed".to_string(),
            "The system now runs your local changes.".to_string()
        )
    );

    let mut switch_failed = local_state();
    switch_failed.phase = Phase::Failed;
    switch_failed.operation = Some(Operation {
        kind: OperationKind::Switch,
        ..operation()
    });
    assert_eq!(
        notify_text_for(switch_failed),
        (
            "Switch failed".to_string(),
            "Switching to your local changes failed.".to_string()
        )
    );

    let mut switch_rolled_back = local_state();
    switch_rolled_back.phase = Phase::Done;
    switch_rolled_back.operation = Some(Operation {
        kind: OperationKind::Switch,
        rolled_back: true,
        ..operation()
    });
    assert_eq!(
        notify_text_for(switch_rolled_back),
        (
            "Previous system restored".to_string(),
            "Your local changes are no longer installed.".to_string()
        )
    );

    let mut switch_pending_boot = local_state();
    switch_pending_boot.phase = Phase::Done;
    switch_pending_boot.restart_required = true;
    switch_pending_boot.pending_boot = Some(PendingBoot {
        boot_id: "boot-1".to_string(),
        revision: "local-head".to_string(),
    });
    switch_pending_boot.operation = Some(Operation {
        kind: OperationKind::Switch,
        ..operation()
    });
    assert_eq!(
        notify_text_for(switch_pending_boot),
        (
            "Restart to finish the switch".to_string(),
            "The changes take effect after a restart.".to_string()
        )
    );
}

#[test]
fn notification_clicked_acts_like_show() {
    let mut state = base_state();
    state.phase = Phase::Available;
    state.popup = Popup::Held;
    state.notified = true;
    let effects = step(&mut state, Event::NotificationClicked, &ctx()).unwrap();
    assert_eq!(state.popup, Popup::Show);
    assert!(state.focus);
    assert!(!state.notified);
    assert!(effects.contains(&Effect::OpenApp));
    assert!(effects.contains(&Effect::CloseNotification));
}

// --- Checks use the pending boot's revision --------------------------------

#[test]
fn check_effect_assumes_the_pending_boot_revision_on_the_same_boot() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    state.next_check = 1;
    state.pending_boot = Some(PendingBoot {
        boot_id: "boot-1".to_string(),
        revision: "pending-rev".to_string(),
    });
    let effects = step(&mut state, Event::Tick, &ctx()).unwrap();
    assert_eq!(
        effects,
        vec![
            Effect::ReadGenerations,
            Effect::Check {
                assume_revision: Some("pending-rev".to_string())
            }
        ]
    );
}

#[test]
fn check_effect_ignores_a_pending_boot_from_another_boot() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    state.next_check = 1;
    state.pending_boot = Some(PendingBoot {
        boot_id: "stale-boot".to_string(),
        revision: "pending-rev".to_string(),
    });
    let effects = step(&mut state, Event::Tick, &ctx()).unwrap();
    assert_eq!(
        effects,
        vec![
            Effect::ReadGenerations,
            Effect::Check {
                assume_revision: None
            }
        ]
    );
}

#[test]
fn record_activation_record_from_a_check_report() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    let record = ActivationRecord {
        toplevel: "/nix/store/found".to_string(),
        revision: "found-rev".to_string(),
        tree: None,
    };
    let report = CheckReport {
        running: flake_updater_contracts::status::RunningSystem {
            toplevel: "/nix/store/found".to_string(),
            revision: None,
            dirty: false,
        },
        relation: Relation::UnknownRevision,
        target: None,
        blocker: None,
        identified: Some(record.clone()),
        searched: None,
    };
    let _ = step(&mut state, Event::CheckFinished(Ok(report)), &ctx()).unwrap();
    assert_eq!(state.activations, vec![record]);
}

// --- Additional behavior checks --------------------------------------------

#[test]
fn start_update_sets_previous_toplevel_from_the_running_system() {
    let mut state = base_state();
    state.phase = Phase::Available;
    state.target = Some(target());
    state.running = Some(flake_updater_contracts::status::RunningSystem {
        toplevel: "/nix/store/current-system".to_string(),
        revision: Some("abc123".to_string()),
        dirty: false,
    });
    let _ = step(&mut state, Event::Invoke(Action::Update), &ctx()).unwrap();
    assert_eq!(
        state.operation.as_ref().unwrap().previous_toplevel,
        Some("/nix/store/current-system".to_string())
    );
}

#[test]
fn started_reads_generations_regardless_of_phase() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    let effects = step(&mut state, Event::Started, &ctx()).unwrap();
    assert!(effects.contains(&Effect::ReadGenerations));
}

#[test]
fn every_check_also_reads_generations() {
    let mut state = base_state();
    state.phase = Phase::Available;
    let effects = step(&mut state, Event::Invoke(Action::Check), &ctx()).unwrap();
    assert!(effects.contains(&Effect::ReadGenerations));
}

#[test]
fn finish_cleaning_clears_awaiting_password() {
    let mut state = base_state();
    state.phase = Phase::Cleaning;
    state.awaiting_password = true;
    state.cleanup_run = Some(CleanupRun {
        operation_id: "op-1".to_string(),
        keep: 5,
        then_update: false,
    });
    let _ = step(&mut state, Event::CleanupNotNeeded, &ctx()).unwrap();
    assert!(!state.awaiting_password);
}

#[test]
fn setup_action_resets_stale_configurations_and_error() {
    let mut state = base_state();
    state.phase = Phase::Setup;
    state.setup = SetupState {
        folders: vec!["/old".to_string()],
        path: "/old".to_string(),
        configurations: vec!["stale-host".to_string()],
        error: Some("stale error".to_string()),
        busy: false,
    };
    let _ = step(&mut state, Event::Invoke(Action::Setup), &ctx()).unwrap();
    assert_eq!(state.setup.configurations, Vec::<String>::new());
    assert_eq!(state.setup.error, None);
    assert!(state.setup.busy);
}

#[test]
fn choose_from_another_phase_resets_stale_setup_and_sets_path() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    state.setup = SetupState {
        configurations: vec!["stale-host".to_string()],
        error: Some("stale error".to_string()),
        ..Default::default()
    };
    let _ = step(
        &mut state,
        Event::Choose {
            path: "/etc/nixos".to_string(),
            configuration: String::new(),
        },
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.setup.configurations, Vec::<String>::new());
    assert_eq!(state.setup.error, None);
    assert_eq!(state.setup.path, "/etc/nixos");
}

#[test]
fn setup_ready_resets_the_setup_state() {
    let mut state = base_state();
    state.phase = Phase::Setup;
    state.setup = SetupState {
        configurations: vec!["stale-host".to_string()],
        error: Some("stale error".to_string()),
        busy: true,
        ..Default::default()
    };
    let new_selection = Selection {
        configuration: "new-host".to_string(),
        ..selection()
    };
    let _ = step(
        &mut state,
        Event::SetupChecked(Ok(SetupOutcome::Ready(new_selection))),
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.setup, SetupState::default());
}

#[test]
fn choose_while_in_setup_sets_setup_path() {
    let mut state = base_state();
    state.phase = Phase::Setup;
    state.setup.busy = false;
    let _ = step(
        &mut state,
        Event::Choose {
            path: "/home/user/dotfiles".to_string(),
            configuration: String::new(),
        },
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.setup.path, "/home/user/dotfiles");
}

#[test]
fn roll_back_available_survives_a_retry_that_fails_before_touching_the_profile_again() {
    let mut state = base_state();
    state.phase = Phase::Activating;
    state.operation = Some(Operation {
        toplevel: Some("/nix/store/new-system".to_string()),
        ..operation()
    });
    let context = ctx();

    // The first attempt changes the profile, then fails to switch.
    let mut first_report = activation_report(ActivationOutcome::Failed, true);
    first_report.operation_id = "op-A".to_string();
    let _ = step(
        &mut state,
        Event::ActivationReported {
            report: Some(first_report),
            current_toplevel: "/nix/store/old".to_string(),
            restart_required: false,
        },
        &context,
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Failed);
    assert!(state.operation.as_ref().unwrap().roll_back_available);
    assert_eq!(
        state.operation.as_ref().unwrap().recorded_id,
        Some("op-A".to_string())
    );

    // The user retries...
    let mut retry_ctx = ctx();
    retry_ctx.fresh_id = "retry-1".to_string();
    let _ = step(&mut state, Event::Invoke(Action::Retry), &retry_ctx).unwrap();
    assert_eq!(state.phase, Phase::Activating);
    assert_eq!(state.operation.as_ref().unwrap().id, "retry-1");

    // ...and cancels the password before this attempt ever touches the
    // profile, landing in failed(authorize) rather than failed(activate).
    let _ = step(
        &mut state,
        Event::ActivationRefused {
            message: "cancelled".to_string(),
            no_agent: false,
        },
        &context,
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Failed);
    assert_eq!(
        state.failure.as_ref().unwrap().stage,
        FailureStage::Authorize
    );
    // roll_back_available was not reset by the early-failing retry...
    assert!(state.operation.as_ref().unwrap().roll_back_available);

    // ...so Roll back is accepted from failed(authorize), and still uses
    // the ID the helper actually recorded, not the retry's own ID.
    let mut rollback_ctx = ctx();
    rollback_ctx.fresh_id = "rb-1".to_string();
    let effects = step(&mut state, Event::Invoke(Action::RollBack), &rollback_ctx).unwrap();
    assert_eq!(state.phase, Phase::RollingBack);
    assert_eq!(
        effects,
        vec![Effect::RollBack {
            operation_id: "rb-1".to_string(),
            failed_operation_id: "op-A".to_string()
        }]
    );
}

#[test]
fn recovery_done_after_reboot_clears_the_popup() {
    let mut state = base_state();
    state.phase = Phase::Done;
    state.popup = Popup::Show;
    state.boot_id = "old-boot".to_string();
    let _ = step(&mut state, Event::Started, &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Idle);
    assert_eq!(state.popup, Popup::None);
}

#[test]
fn tick_in_preset_setup_does_not_retry_while_already_busy() {
    let mut state = base_state();
    state.phase = Phase::Setup;
    state.setup.busy = true;
    state.next_check = 1;
    let mut context = ctx();
    context.preset = true;
    let effects = step(&mut state, Event::Tick, &context).unwrap();
    assert_eq!(effects, Vec::<Effect>::new());
}

#[test]
fn cleaning_without_then_update_up_to_date_goes_idle_despite_a_stale_blocker() {
    let mut state = base_state();
    state.phase = Phase::Cleaning;
    state.relation = Relation::UpToDate;
    state.blocker = Some(Blocker::UnpushedCommits { count: 1 });
    state.cleanup_run = Some(CleanupRun {
        operation_id: "op-1".to_string(),
        keep: 5,
        then_update: false,
    });
    let _ = step(&mut state, Event::CleanupNotNeeded, &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Idle);
}

// --- Local test and switch -------------------------------------------------

#[test]
fn test_action_starts_a_local_build() {
    let mut state = local_state();
    state.phase = Phase::Available;
    let effects = step(&mut state, Event::Invoke(Action::Test), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Building);
    assert_eq!(effects, vec![Effect::BuildLocal { test: true }]);
    let operation = state.operation.as_ref().unwrap();
    assert_eq!(operation.kind, OperationKind::Test);
    assert_eq!(operation.target.revision, "local-head");
    assert_eq!(operation.target.commits, Vec::new());
    assert_eq!(operation.target.commits_total, 0);
    assert!(!state.cancelling);
}

#[test]
fn local_actions_need_a_checkout() {
    let mut state = base_state();
    state.phase = Phase::Available;
    state.local = Some(local_changes());
    assert_eq!(
        step(&mut state, Event::Invoke(Action::Test), &ctx()),
        Err(InvalidAction(Action::Test))
    );
    assert_eq!(
        step(&mut state, Event::Invoke(Action::Switch), &ctx()),
        Err(InvalidAction(Action::Switch))
    );
}

#[test]
fn switch_is_allowed_after_a_passed_or_failed_test() {
    let mut done = local_state();
    done.phase = Phase::Done;
    done.operation = Some(Operation {
        kind: OperationKind::Test,
        ..operation()
    });
    assert!(step(&mut done, Event::Invoke(Action::Switch), &ctx()).is_ok());

    let mut failed = local_state();
    failed.phase = Phase::Failed;
    failed.operation = Some(Operation {
        kind: OperationKind::Test,
        ..operation()
    });
    failed.failure = Some(Failure {
        stage: FailureStage::Build,
        message: "e".to_string(),
        log: Vec::new(),
    });
    assert!(step(&mut failed, Event::Invoke(Action::Switch), &ctx()).is_ok());

    // An update's Done/Failed does not allow it.
    let mut update_done = local_state();
    update_done.phase = Phase::Done;
    update_done.operation = Some(operation());
    assert_eq!(
        step(&mut update_done, Event::Invoke(Action::Switch), &ctx()),
        Err(InvalidAction(Action::Switch))
    );
}

#[test]
fn a_passed_test_is_remembered_and_activates_nothing() {
    let mut state = local_state();
    state.phase = Phase::Building;
    state.operation = Some(Operation {
        kind: OperationKind::Test,
        ..operation()
    });
    let outcome = BuildOutcome {
        toplevel: "/nix/store/test".to_string(),
        previous_toplevel: "/nix/store/current".to_string(),
        downloaded_bytes: 0,
        closure: None,
        local: Some(LocalSource {
            revision: "local-head".to_string(),
            tree: Some("tree-1".to_string()),
        }),
    };
    let effects = step(&mut state, Event::BuildFinished(Ok(outcome)), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Done);
    assert_eq!(state.tested, Some("tree-1".to_string()));
    assert_eq!(state.activations, Vec::new());
    assert!(!effects.iter().any(|e| matches!(e, Effect::Activate { .. })));
    assert!(!effects.contains(&Effect::RemoveOutLink));
    assert!(!effects.contains(&Effect::RestartDaemon));
}

#[test]
fn a_test_without_a_tree_fails() {
    let mut state = local_state();
    state.phase = Phase::Building;
    state.operation = Some(Operation {
        kind: OperationKind::Test,
        ..operation()
    });
    let outcome = BuildOutcome {
        toplevel: "/nix/store/test".to_string(),
        previous_toplevel: "/nix/store/current".to_string(),
        downloaded_bytes: 0,
        closure: None,
        local: Some(LocalSource {
            revision: "local-head".to_string(),
            tree: None,
        }),
    };
    let _ = step(&mut state, Event::BuildFinished(Ok(outcome)), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Failed);
    assert_eq!(state.tested, None);
    assert_eq!(
        state.failure.as_ref().unwrap().message,
        "The files changed during the test."
    );
}

#[test]
fn a_failed_test_forgets_an_earlier_pass() {
    let mut state = local_state();
    state.tested = Some("old-tree".to_string());
    state.phase = Phase::Building;
    state.operation = Some(Operation {
        kind: OperationKind::Test,
        ..operation()
    });
    let _ = step(
        &mut state,
        Event::BuildFinished(Err(BuildFailure::Failed {
            message: "e".to_string(),
            log: Vec::new(),
        })),
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Failed);
    assert_eq!(state.tested, None);
}

#[test]
fn a_cancelled_local_build_returns_to_the_resting_phase() {
    let mut idle = local_state();
    idle.phase = Phase::Building;
    idle.operation = Some(Operation {
        kind: OperationKind::Switch,
        ..operation()
    });
    idle.cancelling = true;
    let _ = step(
        &mut idle,
        Event::BuildFinished(Err(BuildFailure::Cancelled)),
        &ctx(),
    )
    .unwrap();
    assert_eq!(idle.phase, Phase::Idle);
    assert_eq!(idle.operation, None);
    assert!(!idle.cancelling);

    let mut available = local_state();
    available.phase = Phase::Building;
    available.operation = Some(Operation {
        kind: OperationKind::Test,
        ..operation()
    });
    available.cancelling = true;
    available.relation = Relation::Behind;
    available.target = Some(target());
    let _ = step(
        &mut available,
        Event::BuildFinished(Err(BuildFailure::Cancelled)),
        &ctx(),
    )
    .unwrap();
    assert_eq!(available.phase, Phase::Available);

    let mut blocked = local_state();
    blocked.phase = Phase::Building;
    blocked.operation = Some(Operation {
        kind: OperationKind::Switch,
        ..operation()
    });
    blocked.cancelling = true;
    blocked.relation = Relation::Behind;
    blocked.target = Some(target());
    blocked.blocker = Some(Blocker::UnpushedCommits { count: 1 });
    let _ = step(
        &mut blocked,
        Event::BuildFinished(Err(BuildFailure::Cancelled)),
        &ctx(),
    )
    .unwrap();
    assert_eq!(blocked.phase, Phase::Blocked);
}

#[test]
fn a_build_that_ends_while_cancelling_is_cancelled() {
    let mut state = local_state();
    state.phase = Phase::Building;
    state.operation = Some(Operation {
        kind: OperationKind::Switch,
        ..operation()
    });
    state.cancelling = true;
    let outcome = BuildOutcome {
        toplevel: "/nix/store/new".to_string(),
        previous_toplevel: "/nix/store/old".to_string(),
        downloaded_bytes: 1,
        closure: None,
        local: Some(LocalSource {
            revision: "local-head".to_string(),
            tree: Some("tree-1".to_string()),
        }),
    };
    let effects = step(&mut state, Event::BuildFinished(Ok(outcome)), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Idle);
    assert_eq!(state.operation, None);
    assert!(!state.cancelling);
    assert_eq!(effects, Vec::<Effect>::new());

    // Applies to updates too.
    let mut update_state = base_state();
    update_state.phase = Phase::Building;
    update_state.operation = Some(operation());
    update_state.cancelling = true;
    let outcome = BuildOutcome {
        toplevel: "/nix/store/new".to_string(),
        previous_toplevel: "/nix/store/old".to_string(),
        downloaded_bytes: 1,
        closure: None,
        local: None,
    };
    let _ = step(&mut update_state, Event::BuildFinished(Ok(outcome)), &ctx()).unwrap();
    assert_eq!(update_state.phase, Phase::Available);
    assert_eq!(update_state.operation, None);
}

#[test]
fn retry_repeats_the_local_build() {
    let mut switch_state = local_state();
    switch_state.phase = Phase::Failed;
    switch_state.operation = Some(Operation {
        kind: OperationKind::Switch,
        ..operation()
    });
    switch_state.failure = Some(Failure {
        stage: FailureStage::Build,
        message: "e".to_string(),
        log: Vec::new(),
    });
    let effects = step(&mut switch_state, Event::Invoke(Action::Retry), &ctx()).unwrap();
    assert_eq!(switch_state.phase, Phase::Building);
    assert_eq!(effects, vec![Effect::BuildLocal { test: false }]);

    let mut test_state = local_state();
    test_state.phase = Phase::Failed;
    test_state.operation = Some(Operation {
        kind: OperationKind::Test,
        ..operation()
    });
    test_state.failure = Some(Failure {
        stage: FailureStage::Build,
        message: "e".to_string(),
        log: Vec::new(),
    });
    let effects = step(&mut test_state, Event::Invoke(Action::Retry), &ctx()).unwrap();
    assert_eq!(effects, vec![Effect::BuildLocal { test: true }]);
}

#[test]
fn a_local_switch_records_revision_and_tree_and_keeps_the_snooze() {
    let mut state = local_state();
    state.phase = Phase::Building;
    state.operation = Some(Operation {
        kind: OperationKind::Switch,
        target: Target {
            revision: "local-head".to_string(),
            commits: Vec::new(),
            commits_total: 0,
        },
        ..operation()
    });
    state.snoozed_until = Some(50_000);
    let outcome = BuildOutcome {
        toplevel: "/nix/store/new".to_string(),
        previous_toplevel: "/nix/store/old".to_string(),
        downloaded_bytes: 1,
        closure: None,
        local: Some(LocalSource {
            revision: "actual-rev".to_string(),
            tree: Some("tree-1".to_string()),
        }),
    };
    let effects = step(&mut state, Event::BuildFinished(Ok(outcome)), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Activating);
    assert_eq!(
        state.operation.as_ref().unwrap().target.revision,
        "actual-rev"
    );
    assert_eq!(
        state.operation.as_ref().unwrap().tree,
        Some("tree-1".to_string())
    );
    assert_eq!(state.snoozed_until, Some(50_000));
    assert_eq!(
        effects,
        vec![Effect::Activate {
            operation_id: "op-1".to_string(),
            toplevel: "/nix/store/new".to_string(),
            at_boot: false
        }]
    );

    let report = activation_report(ActivationOutcome::Switched, true);
    let _ = step(
        &mut state,
        Event::ActivationReported {
            report: Some(report),
            current_toplevel: "/nix/store/old".to_string(),
            restart_required: false,
        },
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Done);
    assert_eq!(state.snoozed_until, Some(50_000));
    assert_eq!(state.activations.last().unwrap().revision, "actual-rev");
    assert_eq!(
        state.activations.last().unwrap().tree,
        Some("tree-1".to_string())
    );
}

#[test]
fn a_switch_without_a_tree_records_an_empty_tree() {
    let mut state = local_state();
    state.phase = Phase::Building;
    state.operation = Some(Operation {
        kind: OperationKind::Switch,
        target: Target {
            revision: "local-head".to_string(),
            commits: Vec::new(),
            commits_total: 0,
        },
        ..operation()
    });
    let outcome = BuildOutcome {
        toplevel: "/nix/store/same".to_string(),
        previous_toplevel: "/nix/store/same".to_string(),
        downloaded_bytes: 0,
        closure: None,
        local: Some(LocalSource {
            revision: "actual-rev".to_string(),
            tree: None,
        }),
    };
    let _ = step(&mut state, Event::BuildFinished(Ok(outcome)), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Done);
    assert_eq!(state.activations.last().unwrap().tree, Some(String::new()));
}

#[test]
fn rolling_back_a_local_switch_skips_no_revision() {
    let mut state = local_state();
    state.phase = Phase::RollingBack;
    state.operation = Some(Operation {
        kind: OperationKind::Switch,
        ..operation()
    });
    let _ = step(
        &mut state,
        Event::ActivationReported {
            report: Some(activation_report(ActivationOutcome::Switched, true)),
            current_toplevel: "/nix/store/old".to_string(),
            restart_required: false,
        },
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Done);
    assert_eq!(state.skipped_revision, None);
    assert!(state.operation.as_ref().unwrap().rolled_back);
}

#[test]
fn a_restart_during_a_local_build_rests_quietly() {
    let mut state = local_state();
    state.phase = Phase::Building;
    state.operation = Some(Operation {
        kind: OperationKind::Test,
        ..operation()
    });
    state.popup = Popup::None;
    let effects = step(&mut state, Event::Started, &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Idle);
    assert_eq!(state.operation, None);
    assert_eq!(state.popup, Popup::None);
    assert!(!effects.contains(&Effect::ProbeFullscreen));
}

#[test]
fn a_failed_test_does_not_nag() {
    let mut state = local_state();
    state.phase = Phase::Failed;
    state.popup = Popup::None;
    state.next_check = 1;
    state.operation = Some(Operation {
        kind: OperationKind::Test,
        ..operation()
    });
    state.failure = Some(Failure {
        stage: FailureStage::Build,
        message: "e".to_string(),
        log: Vec::new(),
    });
    let context = ctx();
    let effects = step(&mut state, Event::Tick, &context).unwrap();
    assert_eq!(state.phase, Phase::Idle);
    assert_eq!(state.popup, Popup::None);
    assert!(effects.contains(&Effect::Check {
        assume_revision: None
    }));
}

#[test]
fn a_dropped_check_is_repeated() {
    let mut state = base_state();
    state.phase = Phase::Building;
    state.checking = true;
    let context = ctx();
    let report = CheckReport {
        running: flake_updater_contracts::status::RunningSystem {
            toplevel: "/nix/store/x".to_string(),
            revision: Some("abc".to_string()),
            dirty: false,
        },
        relation: Relation::UpToDate,
        target: None,
        blocker: None,
        identified: None,
        searched: None,
    };
    let effects = step(&mut state, Event::CheckFinished(Ok(report)), &context).unwrap();
    assert_eq!(state.phase, Phase::Building);
    assert!(!state.checking);
    assert_eq!(state.next_check, context.now);
    assert_eq!(effects, Vec::<Effect>::new());
}

#[test]
fn a_dropped_check_in_a_failed_update_keeps_next_check_and_does_not_reopen_the_popup() {
    let mut state = base_state();
    state.phase = Phase::Failed;
    state.operation = Some(operation());
    state.failure = Some(Failure {
        stage: FailureStage::Build,
        message: "e".to_string(),
        log: Vec::new(),
    });
    state.popup = Popup::None;
    let context = ctx();
    state.next_check = context.now + context.interval_seconds;
    let report = CheckReport {
        running: flake_updater_contracts::status::RunningSystem {
            toplevel: "/nix/store/x".to_string(),
            revision: Some("abc".to_string()),
            dirty: false,
        },
        relation: Relation::UpToDate,
        target: None,
        blocker: None,
        identified: None,
        searched: None,
    };
    let effects = step(&mut state, Event::CheckFinished(Ok(report)), &context).unwrap();
    assert_eq!(state.phase, Phase::Failed);
    assert!(!state.checking);
    assert_eq!(state.next_check, context.now + context.interval_seconds);
    assert_eq!(effects, Vec::<Effect>::new());

    let effects = step(&mut state, Event::Tick, &context).unwrap();
    assert_eq!(state.popup, Popup::None);
    assert_eq!(effects, Vec::<Effect>::new());
}

#[test]
fn cleaning_forgets_the_previous_operation() {
    let mut state = base_state();
    state.phase = Phase::Available;
    state.operation = Some(operation());
    let _ = step(&mut state, Event::Invoke(Action::Clean(5)), &ctx()).unwrap();
    assert_eq!(state.operation, None);
}

#[test]
fn show_and_tick_inspect_the_checkout_only_while_shown() {
    let mut state = local_state();
    state.phase = Phase::Available;
    state.popup = Popup::None;
    let effects = step(&mut state, Event::Invoke(Action::Show), &ctx()).unwrap();
    assert!(effects.contains(&Effect::InspectLocal));

    let mut held = local_state();
    held.phase = Phase::Available;
    held.popup = Popup::Held;
    held.next_check = 999_999;
    let effects = step(&mut held, Event::Tick, &ctx()).unwrap();
    assert!(!effects.contains(&Effect::InspectLocal));

    let mut shown = local_state();
    shown.phase = Phase::Available;
    shown.popup = Popup::Show;
    shown.next_check = 999_999;
    let effects = step(&mut shown, Event::Tick, &ctx()).unwrap();
    assert!(effects.contains(&Effect::InspectLocal));
}

#[test]
fn new_setup_forgets_local_state() {
    let mut state = local_state();
    state.phase = Phase::Setup;
    state.tested = Some("tree-1".to_string());
    let new_selection = Selection {
        configuration: "other-host".to_string(),
        ..selection()
    };
    let _ = step(
        &mut state,
        Event::SetupChecked(Ok(SetupOutcome::Ready(new_selection))),
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.local, None);
    assert_eq!(state.tested, None);
}

#[test]
fn choose_is_invalid_when_preset_even_without_a_path() {
    let mut state = base_state();
    state.phase = Phase::Setup;
    state.setup.busy = false;
    let mut context = ctx();
    context.preset = true;
    let result = step(
        &mut state,
        Event::Choose {
            path: String::new(),
            configuration: String::new(),
        },
        &context,
    );
    assert_eq!(result, Err(InvalidAction(Action::Setup)));
}

#[test]
fn a_preset_error_notifies_without_mentioning_a_choice() {
    let mut state = base_state();
    state.phase = Phase::Setup;
    state.setup.error = Some("could not read flake.nix".to_string());
    state.popup = Popup::Held;
    let mut context = ctx();
    context.preset = true;
    let effects = step(&mut state, Event::Fullscreen(Fullscreen::Unknown), &context).unwrap();
    assert!(matches!(effects.as_slice(), [Effect::Notify { .. }]));
    let Effect::Notify { title, body } = &effects[0] else {
        unreachable!();
    };
    assert_eq!(title, "Could not read your configuration");
    assert!(!body.to_lowercase().contains("choice") && !body.to_lowercase().contains("choose"));
}
