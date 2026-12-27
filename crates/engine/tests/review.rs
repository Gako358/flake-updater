use flake_updater_contracts::config::{Selection, TargetKind, Ui};
use flake_updater_contracts::state::{
    BuildOutcome, CheckReport, Context, Effect, Event, LocalChanges, LocalSource, Operation,
    OperationKind, PendingBoot, State, Target,
};
use flake_updater_contracts::status::{
    Action, Blocker, Phase, Popup, Relation, RunningSystem, Summary,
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
        review: true,
    }
}

fn ctx_without_review() -> Context {
    Context {
        review: false,
        ..ctx()
    }
}

fn ctx_home_manager() -> Context {
    Context {
        kind: TargetKind::HomeManager,
        ..ctx()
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

fn target() -> Target {
    Target {
        revision: "abc123".to_string(),
        commits: Vec::new(),
        commits_total: 1,
    }
}

fn base_state() -> State {
    State {
        boot_id: "boot-1".to_string(),
        selection: Some(selection()),
        ..Default::default()
    }
}

fn update_operation() -> Operation {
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

fn summary_for(target: &Target) -> Summary {
    Summary {
        old_revision: Some("old-rev".to_string()),
        new_revision: target.revision.clone(),
        commits: target.commits.clone(),
        commits_total: target.commits_total,
        closure: None,
        downloaded_bytes: 10,
        failed_units: Vec::new(),
        cleanup: None,
    }
}

/// A build already sitting in `ready`: phase `Available`, the toplevel
/// differs from the one that is running, so it still needs activation.
fn ready_operation() -> Operation {
    Operation {
        toplevel: Some("/nix/store/new-system".to_string()),
        previous_toplevel: Some("/nix/store/old-system".to_string()),
        summary: Some(summary_for(&target())),
        ..update_operation()
    }
}

fn ready_state() -> State {
    State {
        phase: Phase::Available,
        ready: true,
        popup: Popup::Held,
        target: Some(target()),
        operation: Some(ready_operation()),
        ..base_state()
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

/// `ready_state` with a checkout, so Test and Switch are allowed.
fn ready_state_with_checkout() -> State {
    State {
        selection: Some(Selection {
            checkout: Some(std::path::PathBuf::from("/etc/nixos")),
            ..selection()
        }),
        local: Some(local_changes()),
        ..ready_state()
    }
}

fn build_outcome(toplevel: &str, previous_toplevel: &str) -> BuildOutcome {
    BuildOutcome {
        toplevel: toplevel.to_string(),
        previous_toplevel: previous_toplevel.to_string(),
        downloaded_bytes: 10,
        closure: None,
        local: None,
    }
}

fn check_report(
    running_toplevel: &str,
    relation: Relation,
    target: Option<Target>,
    blocker: Option<Blocker>,
) -> CheckReport {
    CheckReport {
        running: RunningSystem {
            toplevel: running_toplevel.to_string(),
            revision: Some("old-rev".to_string()),
            dirty: false,
        },
        relation,
        target,
        blocker,
        identified: None,
        searched: None,
    }
}

#[test]
fn update_build_finished_with_review_sets_ready_without_activating() {
    let mut state = base_state();
    state.phase = Phase::Building;
    state.operation = Some(update_operation());
    state.snoozed_until = Some(999_999);
    state.popup = Popup::None;
    let effects = step(
        &mut state,
        Event::BuildFinished(Ok(build_outcome(
            "/nix/store/new-system",
            "/nix/store/old-system",
        ))),
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Available);
    assert!(state.ready);
    assert_eq!(state.snoozed_until, None);
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::Activate { .. }))
    );
    assert!(!effects.contains(&Effect::RemoveOutLink));
    assert!(effects.contains(&Effect::ProbeFullscreen));
}

#[test]
fn update_build_finished_without_review_activates_directly() {
    let mut state = base_state();
    state.phase = Phase::Building;
    state.operation = Some(update_operation());
    let effects = step(
        &mut state,
        Event::BuildFinished(Ok(build_outcome(
            "/nix/store/new-system",
            "/nix/store/old-system",
        ))),
        &ctx_without_review(),
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Activating);
    assert!(!state.ready);
    assert_eq!(
        effects,
        vec![Effect::Activate {
            operation_id: "op-1".to_string(),
            toplevel: "/nix/store/new-system".to_string(),
            at_boot: false,
        }]
    );
}

#[test]
fn switch_build_finished_always_activates_even_with_review_on() {
    let mut state = base_state();
    state.phase = Phase::Building;
    state.operation = Some(Operation {
        kind: OperationKind::Switch,
        ..update_operation()
    });
    let outcome = BuildOutcome {
        toplevel: "/nix/store/new-system".to_string(),
        previous_toplevel: "/nix/store/old-system".to_string(),
        downloaded_bytes: 0,
        closure: None,
        local: Some(LocalSource {
            revision: "local-head".to_string(),
            tree: Some("tree-1".to_string()),
        }),
    };
    let effects = step(&mut state, Event::BuildFinished(Ok(outcome)), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Activating);
    assert!(!state.ready);
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::Activate { .. }))
    );
}

#[test]
fn update_build_finished_same_toplevel_with_review_still_finishes_without_activation() {
    let mut state = base_state();
    state.phase = Phase::Building;
    state.operation = Some(update_operation());
    let effects = step(
        &mut state,
        Event::BuildFinished(Ok(build_outcome("/nix/store/same", "/nix/store/same"))),
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Done);
    assert!(!state.ready);
    assert!(effects.contains(&Effect::RemoveOutLink));
    assert!(effects.contains(&Effect::RestartDaemon));
}

#[test]
fn update_build_finished_matching_toplevel_with_a_pending_boot_still_needs_activation() {
    let mut state = base_state();
    state.phase = Phase::Building;
    state.operation = Some(update_operation());
    state.pending_boot = Some(PendingBoot {
        boot_id: "boot-1".to_string(),
        revision: "some-other-rev".to_string(),
    });
    let effects = step(
        &mut state,
        Event::BuildFinished(Ok(build_outcome("/nix/store/same", "/nix/store/same"))),
        &ctx(),
    )
    .unwrap();
    assert_eq!(state.phase, Phase::Available);
    assert!(state.ready);
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::Activate { .. }))
    );
}

#[test]
fn check_finished_error_while_ready_changes_nothing() {
    let mut state = ready_state();
    let before_operation = state.operation.clone();
    let effects = step(
        &mut state,
        Event::CheckFinished(Err("offline".to_string())),
        &ctx(),
    )
    .unwrap();
    assert!(state.ready);
    assert_eq!(state.operation, before_operation);
    assert_eq!(state.phase, Phase::Available);
    assert!(!effects.contains(&Effect::RemoveOutLink));
}

#[test]
fn check_finished_same_target_and_toplevel_keeps_the_ready_build() {
    let mut state = ready_state();
    state.popup = Popup::None;
    let report = check_report(
        "/nix/store/old-system",
        Relation::Behind,
        Some(target()),
        None,
    );
    let effects = step(&mut state, Event::CheckFinished(Ok(report)), &ctx()).unwrap();
    assert!(state.ready);
    assert_eq!(state.phase, Phase::Available);
    assert_eq!(state.blocker, None);
    assert!(state.operation.is_some());
    assert!(!effects.contains(&Effect::RemoveOutLink));
    // The popup was none, so the normal snooze/popup logic re-holds it.
    assert_eq!(state.popup, Popup::Held);
}

#[test]
fn check_finished_same_target_with_a_blocker_still_keeps_the_build_without_the_blocker() {
    let mut state = ready_state();
    let report = check_report(
        "/nix/store/old-system",
        Relation::Behind,
        Some(target()),
        Some(Blocker::UnpushedCommits { count: 2 }),
    );
    let _ = step(&mut state, Event::CheckFinished(Ok(report)), &ctx()).unwrap();
    assert!(state.ready);
    assert_eq!(state.phase, Phase::Available);
    assert_eq!(state.blocker, None);
}

#[test]
fn check_finished_unknown_revision_with_the_same_target_keeps_the_ready_build() {
    let mut state = ready_state();
    let report = check_report(
        "/nix/store/old-system",
        Relation::UnknownRevision,
        Some(target()),
        None,
    );
    let _ = step(&mut state, Event::CheckFinished(Ok(report)), &ctx()).unwrap();
    assert!(state.ready);
    assert_eq!(state.phase, Phase::Available);
}

#[test]
fn daemon_restart_without_a_reboot_keeps_the_ready_build() {
    let mut state = ready_state();
    let _ = step(&mut state, Event::Started, &ctx()).unwrap();
    assert!(state.ready);
    assert_eq!(state.phase, Phase::Available);
}

#[test]
fn a_reboot_keeps_the_ready_build_available() {
    let mut state = ready_state();
    let mut context = ctx();
    context.boot_id = "boot-2".to_string();
    let _ = step(&mut state, Event::Started, &context).unwrap();
    assert!(state.ready);
    assert_eq!(state.phase, Phase::Available);
}

#[test]
fn a_later_action_keeps_the_ready_build() {
    let mut state = ready_state();
    state.popup = Popup::Show;
    let effects = step(&mut state, Event::Invoke(Action::Later1h), &ctx()).unwrap();
    assert!(state.ready);
    assert_eq!(state.phase, Phase::Available);
    assert!(state.snoozed_until.is_some());
    assert!(effects.contains(&Effect::CloseNotification));
}

#[test]
fn an_expired_snooze_checks_again_and_the_popup_is_held_once_more() {
    let mut state = ready_state();
    state.snoozed_until = Some(9_999);
    state.popup = Popup::None;
    let effects = step(&mut state, Event::Tick, &ctx()).unwrap();
    assert!(state.ready);
    assert_eq!(state.snoozed_until, None);
    assert!(effects.contains(&Effect::Check {
        assume_revision: None
    }));

    let report = check_report(
        "/nix/store/old-system",
        Relation::Behind,
        Some(target()),
        None,
    );
    let _ = step(&mut state, Event::CheckFinished(Ok(report)), &ctx()).unwrap();
    assert!(state.ready);
    assert_eq!(state.popup, Popup::Held);
}

#[test]
fn check_finished_with_a_new_target_drops_the_ready_build() {
    let mut state = ready_state();
    let report = check_report(
        "/nix/store/old-system",
        Relation::Behind,
        Some(Target {
            revision: "new-target-rev".to_string(),
            commits: Vec::new(),
            commits_total: 2,
        }),
        None,
    );
    let effects = step(&mut state, Event::CheckFinished(Ok(report)), &ctx()).unwrap();
    assert!(!state.ready);
    assert_eq!(state.operation, None);
    assert!(effects.contains(&Effect::RemoveOutLink));
    assert_eq!(state.phase, Phase::Available);
}

#[test]
fn check_finished_with_a_changed_running_system_drops_the_ready_build() {
    let mut state = ready_state();
    let report = check_report(
        "/nix/store/changed-system",
        Relation::Behind,
        Some(target()),
        None,
    );
    let effects = step(&mut state, Event::CheckFinished(Ok(report)), &ctx()).unwrap();
    assert!(!state.ready);
    assert_eq!(state.operation, None);
    assert!(effects.contains(&Effect::RemoveOutLink));
}

#[test]
fn check_finished_up_to_date_drops_the_ready_build() {
    let mut state = ready_state();
    let report = check_report("/nix/store/old-system", Relation::UpToDate, None, None);
    let effects = step(&mut state, Event::CheckFinished(Ok(report)), &ctx()).unwrap();
    assert!(!state.ready);
    assert_eq!(state.operation, None);
    assert!(effects.contains(&Effect::RemoveOutLink));
    assert_eq!(state.phase, Phase::Idle);
}

#[test]
fn test_action_while_ready_drops_the_build_with_remove_out_link_first() {
    let mut state = ready_state_with_checkout();
    let effects = step(&mut state, Event::Invoke(Action::Test), &ctx()).unwrap();
    assert!(!state.ready);
    assert_eq!(state.phase, Phase::Building);
    assert_eq!(effects.first(), Some(&Effect::RemoveOutLink));
}

#[test]
fn switch_action_while_ready_drops_the_build_with_remove_out_link_first() {
    let mut state = ready_state_with_checkout();
    let effects = step(&mut state, Event::Invoke(Action::Switch), &ctx()).unwrap();
    assert!(!state.ready);
    assert_eq!(state.phase, Phase::Building);
    assert_eq!(effects.first(), Some(&Effect::RemoveOutLink));
}

#[test]
fn clean_action_while_ready_drops_the_build_with_remove_out_link_first() {
    let mut state = ready_state();
    let effects = step(&mut state, Event::Invoke(Action::Clean(5)), &ctx()).unwrap();
    assert!(!state.ready);
    assert_eq!(state.phase, Phase::Cleaning);
    assert_eq!(effects.first(), Some(&Effect::RemoveOutLink));
}

#[test]
fn setup_action_while_ready_drops_the_build_with_remove_out_link_first() {
    let mut state = ready_state();
    let effects = step(&mut state, Event::Invoke(Action::Setup), &ctx()).unwrap();
    assert!(!state.ready);
    assert_eq!(state.phase, Phase::Setup);
    assert_eq!(effects.first(), Some(&Effect::RemoveOutLink));
}

#[test]
fn choose_event_while_ready_drops_the_build_with_remove_out_link_first() {
    let mut state = ready_state();
    let effects = step(
        &mut state,
        Event::Choose {
            path: "/etc/nixos".to_string(),
            configuration: String::new(),
        },
        &ctx(),
    )
    .unwrap();
    assert!(!state.ready);
    assert_eq!(state.phase, Phase::Setup);
    assert_eq!(effects.first(), Some(&Effect::RemoveOutLink));
}

#[test]
fn roll_back_action_while_ready_drops_the_build_with_remove_out_link_first() {
    let mut state = ready_state();
    state.rollback = Some(Operation {
        id: "rollback-op".to_string(),
        ..update_operation()
    });
    let effects = step(&mut state, Event::Invoke(Action::RollBack), &ctx()).unwrap();
    assert!(!state.ready);
    assert_eq!(state.phase, Phase::RollingBack);
    assert_eq!(effects.first(), Some(&Effect::RemoveOutLink));
    assert_eq!(
        state
            .operation
            .as_ref()
            .map(|operation| operation.id.as_str()),
        Some("rollback-op")
    );
}

#[test]
fn update_action_while_ready_is_invalid_and_leaves_state_unchanged() {
    let mut state = ready_state();
    let before = state.clone();
    let result = step(&mut state, Event::Invoke(Action::Update), &ctx());
    assert_eq!(result, Err(InvalidAction(Action::Update)));
    assert_eq!(state, before);
}

#[test]
fn update_clean_action_while_ready_is_invalid_and_leaves_state_unchanged() {
    let mut state = ready_state();
    let before = state.clone();
    let result = step(&mut state, Event::Invoke(Action::UpdateClean(5)), &ctx());
    assert_eq!(result, Err(InvalidAction(Action::UpdateClean(5))));
    assert_eq!(state, before);
}

#[test]
fn install_action_is_invalid_without_a_ready_build() {
    let mut state = base_state();
    state.phase = Phase::Available;
    state.target = Some(target());
    let result = step(&mut state, Event::Invoke(Action::Install), &ctx());
    assert_eq!(result, Err(InvalidAction(Action::Install)));
}

#[test]
fn install_at_boot_on_home_manager_is_invalid() {
    let mut state = ready_state();
    let result = step(
        &mut state,
        Event::Invoke(Action::InstallAtBoot),
        &ctx_home_manager(),
    );
    assert_eq!(result, Err(InvalidAction(Action::InstallAtBoot)));
}

#[test]
fn install_now_action_from_ready_activates_without_at_boot() {
    let mut state = ready_state();
    let effects = step(&mut state, Event::Invoke(Action::Install), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Activating);
    assert!(state.awaiting_password);
    assert_eq!(
        effects,
        vec![Effect::Activate {
            operation_id: "op-1".to_string(),
            toplevel: "/nix/store/new-system".to_string(),
            at_boot: false,
        }]
    );
}

#[test]
fn install_at_next_boot_action_from_ready_on_nixos_activates_at_boot() {
    let mut state = ready_state();
    let effects = step(&mut state, Event::Invoke(Action::InstallAtBoot), &ctx()).unwrap();
    assert_eq!(state.phase, Phase::Activating);
    assert!(state.operation.as_ref().unwrap().at_boot);
    assert_eq!(
        effects,
        vec![Effect::Activate {
            operation_id: "op-1".to_string(),
            toplevel: "/nix/store/new-system".to_string(),
            at_boot: true,
        }]
    );
}

#[test]
fn a_refused_at_boot_install_then_retry_stays_an_at_boot_install() {
    let mut state = ready_state();
    let context = ctx();
    let _ = step(&mut state, Event::Invoke(Action::InstallAtBoot), &context).unwrap();
    assert!(state.operation.as_ref().unwrap().at_boot);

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

    let mut retry_ctx = context.clone();
    retry_ctx.fresh_id = "fresh-2".to_string();
    let effects = step(&mut state, Event::Invoke(Action::Retry), &retry_ctx).unwrap();
    assert_eq!(state.phase, Phase::Activating);
    assert!(state.operation.as_ref().unwrap().at_boot);
    assert_eq!(
        effects,
        vec![Effect::Activate {
            operation_id: "fresh-2".to_string(),
            toplevel: "/nix/store/new-system".to_string(),
            at_boot: true,
        }]
    );
}
