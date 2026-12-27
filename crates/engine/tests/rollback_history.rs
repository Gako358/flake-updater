use flake_updater_contracts::activation::{
    ActivationKind, ActivationOutcome, ActivationReport, ActivationState,
};
use flake_updater_contracts::config::{Selection, TargetKind, Ui};
use flake_updater_contracts::generations::{Generation, GenerationSet};
use flake_updater_contracts::history::{HistoryEntry, HistoryKind, HistoryResult, reversed};
use flake_updater_contracts::state::{
    ActivationRecord, BuildFailure, BuildOutcome, CleanupRun, Context, Effect, Event, Fullscreen,
    LocalSource, Operation, OperationKind, State, Target,
};
use flake_updater_contracts::status::{Action, Failure, FailureStage, Phase, Popup, Summary};
use flake_updater_engine::step;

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

/// The operation that a finished update or switch leaves behind as the
/// roll back offer (`State.rollback`).
fn rollback_op() -> Operation {
    Operation {
        id: "install-1".to_string(),
        toplevel: Some("/nix/store/new-system".to_string()),
        target: target(),
        roll_back_available: true,
        ..operation()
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

fn history_entries(effects: &[Effect]) -> Vec<HistoryEntry> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::RecordHistory(entry) => Some((**entry).clone()),
            _ => None,
        })
        .collect()
}

// --- The offer survives -----------------------------------------------

#[test]
fn roll_back_offer_survives_close_from_done() {
    let mut state = base_state();
    state.phase = Phase::Done;
    state.rollback = Some(rollback_op());
    let _ = step(&mut state, Event::Invoke(Action::Close), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Idle);
    assert_eq!(state.rollback, Some(rollback_op()));
}

#[test]
fn roll_back_offer_survives_a_passed_test() {
    let mut state = base_state();
    state.phase = Phase::Building;
    state.rollback = Some(rollback_op());
    state.operation = Some(Operation {
        kind: OperationKind::Test,
        ..operation()
    });
    let outcome = BuildOutcome {
        toplevel: "/nix/store/test-build".to_string(),
        previous_toplevel: "/nix/store/current".to_string(),
        downloaded_bytes: 0,
        closure: None,
        local: Some(LocalSource {
            revision: "local-head".to_string(),
            tree: Some("tree-1".to_string()),
        }),
    };
    let _ = step(&mut state, Event::BuildFinished(Ok(outcome)), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Done);
    assert_eq!(state.rollback, Some(rollback_op()));
}

#[test]
fn roll_back_offer_survives_a_started_and_cancelled_update() {
    let mut state = base_state();
    state.phase = Phase::Available;
    state.target = Some(target());
    state.rollback = Some(rollback_op());
    let _ = step(&mut state, Event::Invoke(Action::Update), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Building);
    assert_eq!(state.rollback, Some(rollback_op()));

    state.cancelling = true;
    let _ = step(
        &mut state,
        Event::BuildFinished(Err(BuildFailure::Cancelled)),
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Available);
    assert_eq!(state.rollback, Some(rollback_op()));
}

#[test]
fn roll_back_offer_survives_a_reboot() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    state.boot_id = "old-boot".to_string();
    state.rollback = Some(rollback_op());
    let _ = step(&mut state, Event::Started, &ctx()).unwrap();
    assert_eq!(state.rollback, Some(rollback_op()));
}

#[test]
fn the_next_successful_install_replaces_the_offer() {
    let mut state = base_state();
    state.phase = Phase::Activating;
    state.rollback = Some(rollback_op());
    state.operation = Some(Operation {
        id: "op-2".to_string(),
        toplevel: Some("/nix/store/newer-system".to_string()),
        ..operation()
    });
    let _ = step(
        &mut state,
        Event::ActivationReported {
            report: Some(activation_report(ActivationOutcome::Switched, true)),
            current_toplevel: "/nix/store/newer-system".to_string(),
            restart_required: false,
        },
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.rollback.as_ref().unwrap().id, "op-2");
}

// --- ProfileRead ---------------------------------------------------------

#[test]
fn profile_read_same_path_keeps_the_offer() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    state.rollback = Some(rollback_op());
    let _ = step(
        &mut state,
        Event::ProfileRead(rollback_op().toplevel),
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.rollback, Some(rollback_op()));
}

#[test]
fn profile_read_none_keeps_the_offer() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    state.rollback = Some(rollback_op());
    let _ = step(&mut state, Event::ProfileRead(None), &ctx()).unwrap();
    assert_eq!(state.rollback, Some(rollback_op()));
}

#[test]
fn profile_read_another_path_during_activating_keeps_the_offer() {
    let mut state = base_state();
    state.phase = Phase::Activating;
    state.rollback = Some(rollback_op());
    let _ = step(
        &mut state,
        Event::ProfileRead(Some("/nix/store/other".to_string())),
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.rollback, Some(rollback_op()));
}

#[test]
fn profile_read_another_path_during_rolling_back_keeps_the_offer() {
    let mut state = base_state();
    state.phase = Phase::RollingBack;
    state.rollback = Some(rollback_op());
    let _ = step(
        &mut state,
        Event::ProfileRead(Some("/nix/store/other".to_string())),
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.rollback, Some(rollback_op()));
}

#[test]
fn profile_read_another_path_in_idle_ends_the_offer() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    state.operation = Some(Operation {
        roll_back_available: true,
        ..operation()
    });
    state.rollback = Some(rollback_op());
    let _ = step(
        &mut state,
        Event::ProfileRead(Some("/nix/store/other".to_string())),
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.rollback, None);
    assert!(!state.operation.as_ref().unwrap().roll_back_available);
}

// --- Roll back from the new phases and skipped_revision -------------------

#[test]
fn roll_back_from_idle_after_a_test_uses_the_installs_recorded_id() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    state.rollback = Some(Operation {
        recorded_id: Some("attempt-2".to_string()),
        ..rollback_op()
    });
    // A test ran afterward and left its own operation behind with a
    // different id; rolling back must not use it.
    state.operation = Some(Operation {
        id: "test-1".to_string(),
        kind: OperationKind::Test,
        ..operation()
    });
    let effects = step(&mut state, Event::Invoke(Action::RollBack), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::RollingBack);
    assert_eq!(state.operation.as_ref().unwrap().id, "install-1");
    assert_eq!(
        effects,
        vec![Effect::RollBack {
            operation_id: "fresh-1".to_string(),
            failed_operation_id: "attempt-2".to_string(),
        }]
    );
}

#[test]
fn roll_back_success_ends_the_offer_and_sets_skipped_revision_for_an_update() {
    let mut state = base_state();
    state.phase = Phase::RollingBack;
    state.operation = Some(Operation {
        kind: OperationKind::Update,
        ..operation()
    });
    state.rollback = Some(rollback_op());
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
    assert_eq!(state.rollback, None);
    assert_eq!(state.skipped_revision, Some("abc123".to_string()));
}

#[test]
fn roll_back_success_does_not_set_skipped_revision_for_a_switch() {
    let mut state = base_state();
    state.phase = Phase::RollingBack;
    state.operation = Some(Operation {
        kind: OperationKind::Switch,
        ..operation()
    });
    state.rollback = Some(rollback_op());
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
    assert_eq!(state.rollback, None);
    assert_eq!(state.skipped_revision, None);
}

// --- RollBackUnavailable ---------------------------------------------------

#[test]
fn roll_back_unavailable_ends_the_offer_and_goes_failed() {
    let mut state = base_state();
    state.phase = Phase::RollingBack;
    state.operation = Some(Operation {
        roll_back_available: true,
        ..operation()
    });
    state.rollback = Some(rollback_op());
    let effects = step(
        &mut state,
        Event::RollBackUnavailable {
            message: "the system was changed in another way".to_string(),
        },
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Failed);
    assert_eq!(
        state.failure.as_ref().unwrap().stage,
        FailureStage::RollBack
    );
    assert_eq!(state.rollback, None);
    assert!(!state.operation.as_ref().unwrap().roll_back_available);
    assert!(history_entries(&effects).is_empty());
}

#[test]
fn close_after_roll_back_unavailable_returns_to_idle() {
    let mut state = base_state();
    state.phase = Phase::Failed;
    state.failure = Some(Failure {
        stage: FailureStage::RollBack,
        message: "the system was changed in another way".to_string(),
        log: Vec::new(),
    });
    let _ = step(&mut state, Event::Invoke(Action::Close), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Idle);
}

// --- restart_required and the next check's revision after a roll back ----

#[test]
fn roll_back_reported_next_boot_sets_restart_required() {
    let mut state = base_state();
    state.phase = Phase::RollingBack;
    state.operation = Some(operation());
    let _ = step(
        &mut state,
        Event::ActivationReported {
            report: Some(activation_report(ActivationOutcome::NextBoot, true)),
            current_toplevel: "/nix/store/old".to_string(),
            restart_required: false,
        },
        &ctx(),
    )
    .unwrap();
    assert!(state.restart_required);
}

#[test]
fn roll_back_reported_switched_with_restart_required_event_sets_restart_required() {
    let mut state = base_state();
    state.phase = Phase::RollingBack;
    state.operation = Some(operation());
    let _ = step(
        &mut state,
        Event::ActivationReported {
            report: Some(activation_report(ActivationOutcome::Switched, true)),
            current_toplevel: "/nix/store/old".to_string(),
            restart_required: true,
        },
        &ctx(),
    )
    .unwrap();
    assert!(state.restart_required);
}

#[test]
fn a_roll_back_reported_as_next_boot_assumes_the_old_revision_at_the_next_check() {
    let mut state = base_state();
    state.phase = Phase::RollingBack;
    state.operation = Some(Operation {
        old_revision: Some("prior-rev".to_string()),
        ..operation()
    });
    let _ = step(
        &mut state,
        Event::ActivationReported {
            report: Some(activation_report(ActivationOutcome::NextBoot, true)),
            current_toplevel: "/nix/store/old-system".to_string(),
            restart_required: false,
        },
        &ctx(),
    )
    .unwrap();

    state.popup = Popup::None;
    state.next_check = 1;
    let effects = step(&mut state, Event::Tick, &ctx()).unwrap();
    assert!(effects.contains(&Effect::Check {
        assume_revision: Some("prior-rev".to_string())
    }));
}

#[test]
fn a_roll_back_reported_as_next_boot_with_an_unknown_old_revision_assumes_nothing() {
    let mut state = base_state();
    state.phase = Phase::RollingBack;
    state.operation = Some(Operation {
        old_revision: None,
        ..operation()
    });
    let _ = step(
        &mut state,
        Event::ActivationReported {
            report: Some(activation_report(ActivationOutcome::NextBoot, true)),
            current_toplevel: "/nix/store/old-system".to_string(),
            restart_required: false,
        },
        &ctx(),
    )
    .unwrap();

    state.popup = Popup::None;
    state.next_check = 1;
    let effects = step(&mut state, Event::Tick, &ctx()).unwrap();
    assert!(effects.contains(&Effect::Check {
        assume_revision: None
    }));
}

// --- Started on the same boot, and after a reboot -------------------------

#[test]
fn started_with_a_finished_operation_on_the_same_boot_copies_the_roll_back_offer() {
    let mut state = base_state();
    state.phase = Phase::Done;
    state.boot_id = ctx().boot_id;
    let finished_operation = Operation {
        roll_back_available: true,
        ..operation()
    };
    state.operation = Some(finished_operation.clone());
    state.rollback = None;
    let _ = step(&mut state, Event::Started, &ctx()).unwrap();
    assert_eq!(state.rollback, Some(finished_operation));
}

#[test]
fn started_after_a_reboot_does_not_copy_the_roll_back_offer() {
    let mut state = base_state();
    state.phase = Phase::Done;
    state.boot_id = "old-boot".to_string();
    state.operation = Some(Operation {
        roll_back_available: true,
        ..operation()
    });
    state.rollback = None;
    let _ = step(&mut state, Event::Started, &ctx()).unwrap();
    assert_eq!(state.rollback, None);
}

// --- At-boot installs and the running system ------------------------------

#[test]
fn install_now_replaces_an_at_boot_install_and_clears_pending_boot() {
    let mut state = base_state();
    state.phase = Phase::Activating;
    state.operation = Some(Operation {
        target: Target {
            revision: "b-revision".to_string(),
            ..target()
        },
        toplevel: Some("/nix/store/b-system".to_string()),
        at_boot: true,
        ..operation()
    });
    let _ = step(
        &mut state,
        Event::ActivationReported {
            report: Some(activation_report(ActivationOutcome::NextBoot, true)),
            current_toplevel: "/nix/store/old-system".to_string(),
            restart_required: false,
        },
        &ctx(),
    )
    .unwrap();
    assert!(state.pending_boot.is_some());

    state.phase = Phase::Idle;
    state.target = Some(Target {
        revision: "c-revision".to_string(),
        ..target()
    });
    let _ = step(&mut state, Event::Invoke(Action::Update), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Building);

    let outcome = BuildOutcome {
        toplevel: "/nix/store/c-system".to_string(),
        previous_toplevel: "/nix/store/old-system".to_string(),
        downloaded_bytes: 10,
        closure: None,
        local: None,
    };
    let _ = step(&mut state, Event::BuildFinished(Ok(outcome)), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Activating);

    let _ = step(
        &mut state,
        Event::ActivationReported {
            report: Some(activation_report(ActivationOutcome::Switched, true)),
            current_toplevel: "/nix/store/c-system".to_string(),
            restart_required: false,
        },
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.pending_boot, None);

    state.phase = Phase::Idle;
    state.popup = Popup::None;
    state.next_check = 1;
    let effects = step(&mut state, Event::Tick, &ctx()).unwrap();
    assert!(effects.contains(&Effect::Check {
        assume_revision: None
    }));
}

#[test]
fn a_build_matching_the_running_system_still_activates_while_a_boot_is_pending() {
    let mut state = base_state();
    state.phase = Phase::Activating;
    state.operation = Some(Operation {
        target: Target {
            revision: "b-revision".to_string(),
            ..target()
        },
        toplevel: Some("/nix/store/b-system".to_string()),
        at_boot: true,
        ..operation()
    });
    let _ = step(
        &mut state,
        Event::ActivationReported {
            report: Some(activation_report(ActivationOutcome::NextBoot, true)),
            current_toplevel: "/nix/store/old-system".to_string(),
            restart_required: false,
        },
        &ctx(),
    )
    .unwrap();
    assert!(state.pending_boot.is_some());

    state.phase = Phase::Idle;
    state.target = Some(Target {
        revision: "c-revision".to_string(),
        ..target()
    });
    let _ = step(&mut state, Event::Invoke(Action::Update), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Building);

    // The new build happens to match the still-running (pre-boot) system,
    // which would normally skip activation; pending_boot means the profile
    // points elsewhere, so it must still be activated.
    let outcome = BuildOutcome {
        toplevel: "/nix/store/old-system".to_string(),
        previous_toplevel: "/nix/store/old-system".to_string(),
        downloaded_bytes: 0,
        closure: None,
        local: None,
    };
    let effects = step(&mut state, Event::BuildFinished(Ok(outcome)), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Activating);
    assert!(effects.iter().any(|e| matches!(e, Effect::Activate { .. })));
}

// --- Offer persistence edge cases ------------------------------------------

#[test]
fn building_the_already_installed_revision_again_after_close_keeps_the_offer() {
    let mut state = base_state();
    state.phase = Phase::Building;
    state.rollback = Some(rollback_op());
    state.operation = Some(Operation {
        target: target(),
        ..operation()
    });
    let outcome = BuildOutcome {
        toplevel: "/nix/store/current".to_string(),
        previous_toplevel: "/nix/store/current".to_string(),
        downloaded_bytes: 0,
        closure: None,
        local: None,
    };
    let _ = step(&mut state, Event::BuildFinished(Ok(outcome)), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Done);
    assert!(state.rollback.is_some());

    let _ = step(&mut state, Event::Invoke(Action::Close), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Idle);
    assert!(state.rollback.is_some());
}

#[test]
fn an_offer_ended_by_profile_read_does_not_return_at_the_next_started() {
    let mut state = base_state();
    state.phase = Phase::Idle;
    state.operation = Some(Operation {
        roll_back_available: true,
        ..operation()
    });
    state.rollback = Some(rollback_op());
    let _ = step(
        &mut state,
        Event::ProfileRead(Some("/nix/store/other".to_string())),
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.rollback, None);

    state.boot_id = ctx().boot_id;
    let _ = step(&mut state, Event::Started, &ctx()).unwrap();
    assert_eq!(state.rollback, None);
}

// --- Notification texts -----------------------------------------------

#[test]
fn notification_after_a_finished_roll_back_of_an_update_has_the_new_text() {
    let mut state = base_state();
    state.phase = Phase::RollingBack;
    state.operation = Some(Operation {
        kind: OperationKind::Update,
        ..operation()
    });
    state.popup = Popup::None;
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
    assert_eq!(state.popup, Popup::Held);

    let effects = step(&mut state, Event::Fullscreen(Fullscreen::Unknown), &ctx()).unwrap();
    let [Effect::Notify { title, body }] = effects.as_slice() else {
        panic!("expected a single Notify effect");
    };
    assert_eq!(title, "Previous system restored");
    assert_eq!(body, "This update will not be offered again.");
}

#[test]
fn notification_after_a_failed_roll_back_has_the_new_text() {
    let mut state = base_state();
    state.phase = Phase::RollingBack;
    state.operation = Some(operation());
    state.popup = Popup::None;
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
    assert_eq!(state.popup, Popup::Held);

    let effects = step(&mut state, Event::Fullscreen(Fullscreen::Unknown), &ctx()).unwrap();
    let [Effect::Notify { title, body }] = effects.as_slice() else {
        panic!("expected a single Notify effect");
    };
    assert_eq!(title, "Roll back failed");
    assert_eq!(body, "The previous system was not restored.");
}

// --- History recording -------------------------------------------------

#[test]
fn failed_prepare_of_an_update_records_one_history_entry() {
    let mut state = base_state();
    state.phase = Phase::Preparing;
    state.operation = Some(operation());
    let effects = step(
        &mut state,
        Event::PrepareFinished(Err("git error".to_string())),
        &ctx(),
    )
    .unwrap();
    let entries = history_entries(&effects);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id, "op-1");
    assert_eq!(entries[0].kind, HistoryKind::Update);
    assert_eq!(entries[0].result, HistoryResult::Failed);
    assert_eq!(entries[0].error.as_deref(), Some("git error"));
}

#[test]
fn failed_build_of_an_update_records_one_history_entry() {
    let mut state = base_state();
    state.phase = Phase::Building;
    state.operation = Some(operation());
    let effects = step(
        &mut state,
        Event::BuildFinished(Err(BuildFailure::Failed {
            message: "no space".to_string(),
            log: vec!["line".to_string()],
        })),
        &ctx(),
    )
    .unwrap();
    let entries = history_entries(&effects);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id, "op-1");
    assert_eq!(entries[0].kind, HistoryKind::Update);
    assert_eq!(entries[0].result, HistoryResult::Failed);
    assert_eq!(entries[0].error.as_deref(), Some("no space"));
}

#[test]
fn failed_activate_of_an_update_records_one_history_entry() {
    let mut state = base_state();
    state.phase = Phase::Activating;
    state.operation = Some(operation());
    let mut report = activation_report(ActivationOutcome::Failed, true);
    report.message = Some("switch failed".to_string());
    let effects = step(
        &mut state,
        Event::ActivationReported {
            report: Some(report),
            current_toplevel: "/nix/store/old".to_string(),
            restart_required: false,
        },
        &ctx(),
    )
    .unwrap();
    let entries = history_entries(&effects);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id, "op-1");
    assert_eq!(entries[0].kind, HistoryKind::Update);
    assert_eq!(entries[0].result, HistoryResult::Failed);
    assert_eq!(entries[0].error.as_deref(), Some("switch failed"));
}

#[test]
fn a_finished_update_records_one_history_entry_before_remove_out_link_and_restart() {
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
    let entries = history_entries(&effects);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id, "op-1");
    assert_eq!(entries[0].kind, HistoryKind::Update);
    assert_eq!(entries[0].result, HistoryResult::Installed);
    assert_eq!(entries[0].error, None);

    let record_index = effects
        .iter()
        .position(|effect| matches!(effect, Effect::RecordHistory(_)))
        .unwrap();
    let remove_index = effects
        .iter()
        .position(|effect| matches!(effect, Effect::RemoveOutLink))
        .unwrap();
    let restart_index = effects
        .iter()
        .position(|effect| matches!(effect, Effect::RestartDaemon))
        .unwrap();
    assert!(record_index < remove_index);
    assert!(record_index < restart_index);
}

#[test]
fn a_same_system_build_records_one_installed_history_entry() {
    let mut state = base_state();
    state.phase = Phase::Building;
    state.operation = Some(operation());
    let outcome = BuildOutcome {
        toplevel: "/nix/store/same".to_string(),
        previous_toplevel: "/nix/store/same".to_string(),
        downloaded_bytes: 0,
        closure: None,
        local: None,
    };
    let effects = step(&mut state, Event::BuildFinished(Ok(outcome)), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Done);
    let entries = history_entries(&effects);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].kind, HistoryKind::Update);
    assert_eq!(entries[0].result, HistoryResult::Installed);
}

#[test]
fn a_finished_switch_records_one_history_entry() {
    let mut state = base_state();
    state.phase = Phase::Activating;
    state.operation = Some(Operation {
        kind: OperationKind::Switch,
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
    let entries = history_entries(&effects);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].kind, HistoryKind::Switch);
    assert_eq!(entries[0].result, HistoryResult::Installed);
}

#[test]
fn a_roll_back_records_one_history_entry_with_the_reversed_summary() {
    let mut state = base_state();
    state.phase = Phase::RollingBack;
    let summary = Summary {
        old_revision: Some("old-rev".to_string()),
        new_revision: "abc123".to_string(),
        commits: Vec::new(),
        commits_total: 1,
        closure: None,
        downloaded_bytes: 0,
        failed_units: Vec::new(),
        cleanup: None,
    };
    state.operation = Some(Operation {
        roll_back_id: Some("rb-1".to_string()),
        summary: Some(summary.clone()),
        ..operation()
    });
    let effects = step(
        &mut state,
        Event::ActivationReported {
            report: Some(activation_report(ActivationOutcome::Switched, true)),
            current_toplevel: "/nix/store/old-system".to_string(),
            restart_required: false,
        },
        &ctx(),
    )
    .unwrap();
    let entries = history_entries(&effects);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id, "rb-1");
    assert_eq!(entries[0].kind, HistoryKind::RollBack);
    assert_eq!(entries[0].result, HistoryResult::Installed);
    assert_eq!(entries[0].summary, reversed(&summary));
}

#[test]
fn a_failed_build_that_is_retried_keeps_its_id() {
    let mut state = base_state();
    state.phase = Phase::Failed;
    state.operation = Some(operation());
    state.failure = Some(Failure {
        stage: FailureStage::Build,
        message: "e".to_string(),
        log: Vec::new(),
    });
    let mut context = ctx();
    context.fresh_id = "should-not-be-used".to_string();
    let _ = step(&mut state, Event::Invoke(Action::Retry), &context).unwrap();
    assert_eq!(state.phase, Phase::Building);
    assert_eq!(state.operation.as_ref().unwrap().id, "op-1");
}

#[test]
fn a_passed_test_records_no_history_entry() {
    let mut state = base_state();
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
    assert!(history_entries(&effects).is_empty());
}

#[test]
fn a_clean_up_records_no_history_entry() {
    let mut state = base_state();
    state.phase = Phase::Cleaning;
    state.cleanup_run = Some(CleanupRun {
        operation_id: "op-1".to_string(),
        keep: 5,
        then_update: false,
    });
    let report = activation_report(ActivationOutcome::Cleaned, false);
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
    assert!(history_entries(&effects).is_empty());
}

#[test]
fn a_cancelled_build_records_no_history_entry() {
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
    assert!(history_entries(&effects).is_empty());
}

#[test]
fn a_refused_password_records_no_history_entry() {
    let mut state = base_state();
    state.phase = Phase::Activating;
    state.operation = Some(operation());
    let effects = step(
        &mut state,
        Event::ActivationRefused {
            message: "cancelled".to_string(),
            no_agent: false,
        },
        &ctx(),
    )
    .unwrap();
    assert!(history_entries(&effects).is_empty());
}

// --- Restoring a chosen generation ----------------------------------------

/// Generations 1 to 3 with the offer's system (`abc123`) installed as 3.
fn state_with_generations() -> State {
    let generation = |number, toplevel: &str| Generation {
        number,
        toplevel: toplevel.to_string(),
        created: None,
    };
    State {
        phase: Phase::Idle,
        rollback: Some(rollback_op()),
        generations: Some(GenerationSet {
            generations: vec![
                generation(1, "/nix/store/first"),
                generation(2, "/nix/store/second"),
                generation(3, "/nix/store/new-system"),
            ],
            protected: Vec::new(),
        }),
        activations: vec![ActivationRecord {
            toplevel: "/nix/store/first".to_string(),
            revision: "first-rev".to_string(),
            tree: None,
        }],
        ..base_state()
    }
}

fn restore_reported(state: &mut State, outcome: ActivationOutcome) -> Vec<Effect> {
    let mut report = activation_report(outcome, true);
    report.operation_id = "fresh-1".to_string();
    step(
        state,
        Event::ActivationReported {
            report: Some(report),
            current_toplevel: String::new(),
            restart_required: false,
        },
        &ctx(),
    )
    .unwrap()
}

#[test]
fn a_chosen_generation_is_restored_and_the_undone_update_is_skipped() {
    let mut state = state_with_generations();
    let effects = step(&mut state, Event::Invoke(Action::RollBackTo(1)), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Activating);
    assert!(state.awaiting_password);
    assert_eq!(
        effects,
        vec![Effect::Activate {
            operation_id: "fresh-1".to_string(),
            toplevel: "/nix/store/first".to_string(),
            at_boot: false,
        }]
    );

    let effects = restore_reported(&mut state, ActivationOutcome::Switched);
    assert_eq!(state.phase, Phase::Done);
    assert_eq!(state.skipped_revision, Some("abc123".to_string()));
    let entries = history_entries(&effects);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].kind, HistoryKind::RollBack);
    assert_eq!(entries[0].result, HistoryResult::Installed);
    assert_eq!(entries[0].summary.old_revision, Some("abc123".to_string()));
    assert_eq!(entries[0].summary.new_revision, "first-rev");
}

#[test]
fn another_generation_can_be_chosen_after_a_restore() {
    let mut state = state_with_generations();
    step(&mut state, Event::Invoke(Action::RollBackTo(1)), &ctx()).unwrap();
    restore_reported(&mut state, ActivationOutcome::Switched);

    step(&mut state, Event::Invoke(Action::RollBackTo(2)), &ctx()).unwrap();
    restore_reported(&mut state, ActivationOutcome::Switched);
    assert_eq!(
        state.rollback.as_ref().unwrap().toplevel.as_deref(),
        Some("/nix/store/second")
    );
    assert_eq!(state.skipped_revision, Some("abc123".to_string()));
}

#[test]
fn undoing_a_restore_keeps_the_skipped_update() {
    let mut state = state_with_generations();
    step(&mut state, Event::Invoke(Action::RollBackTo(1)), &ctx()).unwrap();
    restore_reported(&mut state, ActivationOutcome::Switched);
    step(&mut state, Event::Invoke(Action::RollBack), &ctx()).unwrap();
    restore_reported(&mut state, ActivationOutcome::Switched);
    assert_eq!(state.skipped_revision, Some("abc123".to_string()));
}

#[test]
fn a_generation_with_an_unknown_revision_leaves_no_activation_record() {
    let mut state = state_with_generations();
    let before = state.activations.clone();
    step(&mut state, Event::Invoke(Action::RollBackTo(2)), &ctx()).unwrap();
    restore_reported(&mut state, ActivationOutcome::NextBoot);
    assert_eq!(state.activations, before);
    assert!(state.restart_required);
}

#[test]
fn a_missing_or_installed_generation_or_no_offer_is_invalid() {
    for number in [3, 9] {
        let mut state = state_with_generations();
        let before = state.clone();
        let event = Event::Invoke(Action::RollBackTo(number));
        assert!(step(&mut state, event, &ctx()).is_err());
        assert_eq!(state, before);
    }
    let mut state = state_with_generations();
    state.rollback = None;
    assert!(step(&mut state, Event::Invoke(Action::RollBackTo(1)), &ctx()).is_err());
}

#[test]
fn a_failed_restore_can_be_retried_and_still_skips_the_undone_update() {
    let mut state = state_with_generations();
    step(&mut state, Event::Invoke(Action::RollBackTo(1)), &ctx()).unwrap();
    let effects = restore_reported(&mut state, ActivationOutcome::Failed);
    assert_eq!(state.phase, Phase::Failed);
    assert_eq!(history_entries(&effects)[0].kind, HistoryKind::RollBack);

    let effects = step(&mut state, Event::Invoke(Action::Retry), &ctx()).unwrap();
    assert!(matches!(
        &effects[..],
        [Effect::Activate { toplevel, .. }] if toplevel == "/nix/store/first"
    ));
    restore_reported(&mut state, ActivationOutcome::Switched);
    assert_eq!(state.skipped_revision, Some("abc123".to_string()));
}

#[test]
fn a_generation_can_be_chosen_after_a_failed_install() {
    let mut state = state_with_generations();
    state.phase = Phase::Failed;
    state.operation = state.rollback.clone();
    state.failure = Some(Failure {
        stage: FailureStage::Activate,
        message: "boom".to_string(),
        log: Vec::new(),
    });
    step(&mut state, Event::Invoke(Action::RollBackTo(2)), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Activating);
    assert_eq!(state.failure, None);
}
