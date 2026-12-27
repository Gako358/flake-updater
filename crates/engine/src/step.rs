use flake_updater_contracts::activation::{ActivationOutcome, ActivationReport};
use flake_updater_contracts::config::{TargetKind, Ui};
use flake_updater_contracts::generations::MIN_KEEP;
use flake_updater_contracts::history::{HistoryEntry, HistoryKind, HistoryResult, reversed};
use flake_updater_contracts::state::{
    ActivationRecord, BuildFailure, BuildOutcome, Context, Effect, Event, Fullscreen, LocalChanges,
    Operation, OperationKind, PendingBoot, SetupError, SetupOutcome, SetupState, State, Target,
};
use flake_updater_contracts::status::{
    Action, Blocker, CleanupResult, Failure, FailureStage, Phase, Popup, Progress, Relation,
    Summary,
};

use crate::InvalidAction;

/// Runs `event` against a clone of `state`, committing the result only when
/// the action was valid, so that `state` is left untouched on `InvalidAction`.
pub fn step(state: &mut State, event: Event, ctx: &Context) -> Result<Vec<Effect>, InvalidAction> {
    let mut working = state.clone();
    let was_ready = working.ready;
    let mut effects = apply(&mut working, event, ctx)?;
    // Any move away from `Available` drops a ready build that a handler
    // did not already account for. `Activating` keeps the link for the
    // activation that is about to run.
    if was_ready && working.phase != Phase::Available {
        working.ready = false;
        if working.phase != Phase::Activating && !effects.contains(&Effect::RemoveOutLink) {
            effects.insert(0, Effect::RemoveOutLink);
        }
    }
    *state = working;
    Ok(effects)
}

fn apply(state: &mut State, event: Event, ctx: &Context) -> Result<Vec<Effect>, InvalidAction> {
    match event {
        Event::Started => Ok(handle_started(state, ctx)),
        Event::Tick => Ok(handle_tick(state, ctx)),
        Event::Invoke(action) => handle_invoke(state, ctx, action),
        Event::CheckFinished(result) => Ok(handle_check_finished(state, ctx, result)),
        Event::PrepareFinished(result) => Ok(handle_prepare_finished(state, ctx, result)),
        Event::BuildProgress(progress) => Ok(handle_build_progress(state, progress)),
        Event::BuildFinished(result) => Ok(handle_build_finished(state, ctx, result)),
        Event::ActivationStarted => Ok(handle_activation_started(state)),
        Event::ActivationRefused { message, no_agent } => {
            Ok(handle_activation_refused(state, ctx, message, no_agent))
        }
        Event::ActivationReported {
            report,
            current_toplevel,
            restart_required,
        } => Ok(handle_activation_reported(
            state,
            ctx,
            report,
            current_toplevel,
            restart_required,
        )),
        Event::Fullscreen(fullscreen) => Ok(handle_fullscreen(state, ctx, fullscreen)),
        Event::NotificationClicked => Ok(handle_notification_clicked(state)),
        Event::GenerationsRead(set) => {
            state.generations = set;
            Ok(Vec::new())
        }
        Event::CleanupProgress(text) => Ok(handle_cleanup_progress(state, text)),
        Event::CleanupNotNeeded => Ok(handle_cleanup_not_needed(state, ctx)),
        Event::FoldersFound(folders) => Ok(handle_folders_found(state, folders)),
        Event::Choose {
            path,
            configuration,
        } => handle_choose(state, ctx, path, configuration),
        Event::SetupChecked(result) => Ok(handle_setup_checked(state, ctx, result)),
        Event::LocalInspected(changes) => Ok(handle_local_inspected(state, changes)),
        Event::ProfileRead(path) => Ok(handle_profile_read(state, path)),
        Event::RollBackUnavailable { message } => {
            Ok(handle_roll_back_unavailable(state, ctx, message))
        }
    }
}

// --- Cross-cutting helpers -------------------------------------------------

/// Sets the popup to held and probes fullscreen, but only when it was none.
fn maybe_hold(state: &mut State, effects: &mut Vec<Effect>) {
    if state.popup == Popup::None {
        state.popup = Popup::Held;
        state.focus = false;
        state.notified = false;
        effects.push(Effect::ProbeFullscreen);
    }
}

/// Sets the popup to none. Closing a shown panel popup also stops the panel.
fn close_popup(state: &mut State, ctx: &Context, effects: &mut Vec<Effect>) {
    let was_show = state.popup == Popup::Show;
    state.popup = Popup::None;
    state.focus = false;
    state.notified = false;
    if was_show && ctx.ui == Ui::Panel {
        effects.push(Effect::ClosePanel);
    }
}

fn operation_kind(state: &State) -> OperationKind {
    state
        .operation
        .as_ref()
        .map(|operation| operation.kind)
        .unwrap_or_default()
}

fn restored_generation(state: &State) -> Option<u32> {
    state
        .operation
        .as_ref()
        .and_then(|operation| operation.generation)
}

/// The installed operation that a roll back undoes, when one is offered.
fn roll_back_source(state: &State) -> Option<Operation> {
    match state.phase {
        // A retry that fails before authorization (or before activation)
        // lands in authorize or activate, but an earlier attempt of the
        // same operation may already have changed the profile;
        // roll_back_available/recorded_id stay set either way, so both
        // stages are accepted.
        Phase::Failed => {
            let stage = state.failure.as_ref().map(|failure| failure.stage);
            state
                .operation
                .clone()
                .filter(|operation| operation.roll_back_available)
                .filter(|_| {
                    matches!(
                        stage,
                        Some(FailureStage::Activate | FailureStage::Authorize)
                    )
                })
        }
        // From the resting phases and Done, the lasting offer (not the
        // current operation) is what is rolled back.
        Phase::Idle | Phase::Available | Phase::Blocked | Phase::Done => state.rollback.clone(),
        _ => None,
    }
}

/// An operation that installs the system of generation `number`, or `None`
/// when that generation is gone or is what `source` installed.
fn restore_operation(
    state: &State,
    ctx: &Context,
    source: &Operation,
    number: u32,
) -> Option<Operation> {
    let toplevel = state
        .generations
        .as_ref()?
        .generations
        .iter()
        .find(|generation| generation.number == number)
        .map(|generation| generation.toplevel.clone())
        .filter(|toplevel| Some(toplevel) != source.toplevel.as_ref())?;
    let known = state
        .activations
        .iter()
        .rev()
        .find(|record| record.toplevel == toplevel);
    let target = Target {
        revision: known
            .map(|record| record.revision.clone())
            .unwrap_or_default(),
        commits: Vec::new(),
        commits_total: 0,
    };
    let mut operation = Operation {
        tree: known.and_then(|record| record.tree.clone()),
        old_revision: Some(source.target.revision.clone()).filter(|revision| !revision.is_empty()),
        previous_toplevel: source.toplevel.clone(),
        toplevel: Some(toplevel),
        generation: Some(number),
        ..new_operation(state, ctx, OperationKind::Update, target)
    };
    operation.summary = Some(summary_or_fallback(&operation));
    Some(operation)
}

fn resting_phase(state: &State) -> Phase {
    if state.relation != Relation::Behind || state.target.is_none() {
        Phase::Idle
    } else if state.blocker.is_some() {
        Phase::Blocked
    } else {
        Phase::Available
    }
}

/// A checkout, and a phase where test/switch results (success or failure)
/// would still apply, or where none has run yet.
fn local_work_allowed(state: &State) -> bool {
    let checkout = state
        .selection
        .as_ref()
        .is_some_and(|selection| selection.checkout.is_some());
    checkout
        && match state.phase {
            Phase::Idle | Phase::Available | Phase::Blocked => true,
            Phase::Done | Phase::Failed => operation_kind(state) == OperationKind::Test,
            _ => false,
        }
}

fn inspect_local(state: &State, effects: &mut Vec<Effect>) {
    if local_work_allowed(state) {
        effects.push(Effect::InspectLocal);
    }
}

/// Builds the operation the same way `start_update` does, for a fresh
/// update, test or switch.
fn new_operation(state: &State, ctx: &Context, kind: OperationKind, target: Target) -> Operation {
    let old_revision = state.running.as_ref().and_then(|r| r.revision.clone());
    let previous_toplevel = state.running.as_ref().map(|r| r.toplevel.clone());
    Operation {
        id: ctx.fresh_id.clone(),
        roll_back_id: None,
        recorded_id: None,
        kind,
        tree: None,
        target,
        old_revision,
        toplevel: None,
        previous_toplevel,
        summary: None,
        roll_back_available: false,
        rolled_back: false,
        at_boot: false,
        generation: None,
    }
}

/// The build effect for the current operation: a remote `Build` for an
/// update, a local build otherwise.
fn build_effect(state: &State) -> Effect {
    match operation_kind(state) {
        OperationKind::Update => Effect::Build {
            target: state
                .operation
                .as_ref()
                .map(|operation| operation.target.revision.clone())
                .unwrap_or_default(),
        },
        OperationKind::Test => Effect::BuildLocal { test: true },
        OperationKind::Switch => Effect::BuildLocal { test: false },
    }
}

/// Test leaves `next_check` alone: "Test failed" or a passed test must not
/// shorten the next remote check.
fn enter_done(state: &mut State, ctx: &Context, effects: &mut Vec<Effect>) {
    state.phase = Phase::Done;
    maybe_hold(state, effects);
    if operation_kind(state) != OperationKind::Test {
        state.next_check = ctx.now + ctx.interval_seconds;
    }
}

fn enter_failed(
    state: &mut State,
    ctx: &Context,
    stage: FailureStage,
    message: String,
    log: Vec<String>,
    effects: &mut Vec<Effect>,
) {
    state.phase = Phase::Failed;
    state.failure = Some(Failure {
        stage,
        message,
        log,
    });
    maybe_hold(state, effects);
    if operation_kind(state) != OperationKind::Test {
        state.next_check = ctx.now + ctx.interval_seconds;
    }
}

fn enter_blocked(state: &mut State, blocker: Blocker, effects: &mut Vec<Effect>) {
    state.phase = Phase::Blocked;
    state.blocker = Some(blocker);
    maybe_hold(state, effects);
}

fn push_activation(state: &mut State, record: ActivationRecord) {
    state.activations.push(record);
    let len = state.activations.len();
    if len > 20 {
        state.activations.drain(0..len - 20);
    }
}

/// Records which activation attempt actually touched the profile (the one
/// whose ID the helper's rollback.json holds), and keeps a roll back
/// available once that happened even if a later attempt for the same
/// operation fails before touching the profile again.
fn record_profile_change(
    operation: &mut Operation,
    report_operation_id: &str,
    profile_changed: bool,
) {
    if profile_changed {
        operation.recorded_id = Some(report_operation_id.to_string());
    }
    operation.roll_back_available = profile_changed || operation.recorded_id.is_some();
}

/// A copy of the finished operation becomes the lasting roll back offer,
/// after its summary is complete. Restoring a chosen generation also undoes
/// the update the previous offer stood for, so that is not offered again.
fn set_rollback_offer(state: &mut State) {
    if let Some(operation) = state.operation.as_ref() {
        if operation.generation.is_some()
            && let Some(undone) = state.rollback.as_ref()
            && undone.kind == OperationKind::Update
            && undone.generation.is_none()
        {
            state.skipped_revision = Some(undone.target.revision.clone());
        }
        state.rollback = Some(operation.clone());
    }
}

/// Ends the lasting offer. `operation.roll_back_available` is also cleared
/// outside `Failed`, so the `Started` migration cannot bring the offer back
/// from a stale operation.
fn end_rollback_offer(state: &mut State) {
    state.rollback = None;
    if state.phase != Phase::Failed
        && let Some(operation) = state.operation.as_mut()
    {
        operation.roll_back_available = false;
    }
}

fn summary_or_fallback(operation: &Operation) -> Summary {
    operation.summary.clone().unwrap_or_else(|| Summary {
        old_revision: operation.old_revision.clone(),
        new_revision: operation.target.revision.clone(),
        commits: operation.target.commits.clone(),
        commits_total: operation.target.commits_total,
        closure: None,
        downloaded_bytes: 0,
        failed_units: Vec::new(),
        cleanup: None,
    })
}

/// One `HistoryEntry` for a finished or failed update, switch or restore of
/// a chosen generation.
fn history_entry_for_operation(
    operation: &Operation,
    ctx: &Context,
    result: HistoryResult,
    error: Option<String>,
) -> HistoryEntry {
    let kind = match operation.kind {
        _ if operation.generation.is_some() => HistoryKind::RollBack,
        OperationKind::Update => HistoryKind::Update,
        OperationKind::Switch => HistoryKind::Switch,
        OperationKind::Test => HistoryKind::Update,
    };
    HistoryEntry {
        id: operation.id.clone(),
        time: ctx.now,
        kind,
        result,
        summary: summary_or_fallback(operation),
        error,
    }
}

/// One `HistoryEntry` for a roll back that ran, using the reversed summary
/// and the roll back's own id.
fn history_entry_for_roll_back(
    operation: &Operation,
    ctx: &Context,
    result: HistoryResult,
    error: Option<String>,
) -> HistoryEntry {
    HistoryEntry {
        id: operation.roll_back_id.clone().unwrap_or_default(),
        time: ctx.now,
        kind: HistoryKind::RollBack,
        result,
        summary: reversed(&summary_or_fallback(operation)),
        error,
    }
}

fn check_effect(state: &State) -> Effect {
    let assume_revision = state
        .pending_boot
        .as_ref()
        .filter(|pending| pending.boot_id == state.boot_id)
        .map(|pending| pending.revision.clone())
        .filter(|revision| !revision.is_empty());
    Effect::Check { assume_revision }
}

fn push_check(state: &mut State, ctx: &Context, effects: &mut Vec<Effect>) {
    state.checking = true;
    state.next_check = ctx.now + ctx.interval_seconds;
    // Read before the check result, so a disappeared generation does not
    // wait for a clean-up to be noticed.
    effects.push(Effect::ReadGenerations);
    effects.push(check_effect(state));
}

/// Builds the operation and starts preparing (with a checkout) or building
/// (without one) for `state.target`.
fn start_update(state: &mut State, ctx: &Context, effects: &mut Vec<Effect>) {
    let Some(target) = state.target.clone() else {
        return;
    };
    state.operation = Some(new_operation(
        state,
        ctx,
        OperationKind::Update,
        target.clone(),
    ));
    state.progress = None;
    state.cancelling = false;
    let has_checkout = state
        .selection
        .as_ref()
        .is_some_and(|selection| selection.checkout.is_some());
    if has_checkout {
        state.phase = Phase::Preparing;
        effects.push(Effect::Prepare {
            target: target.revision,
        });
    } else {
        state.phase = Phase::Building;
        effects.push(Effect::Build {
            target: target.revision,
        });
    }
}

fn start_clean(state: &mut State, ctx: &Context, keep: u32, then_update: bool) -> Vec<Effect> {
    let operation_id = ctx.fresh_id.clone();
    state.cleanup_run = Some(flake_updater_contracts::state::CleanupRun {
        operation_id: operation_id.clone(),
        keep,
        then_update,
    });
    state.phase = Phase::Cleaning;
    state.awaiting_password = ctx.kind == TargetKind::Nixos;
    state.progress = None;
    // A clean-up failure must never be mistaken for a failed local operation.
    state.operation = None;
    vec![Effect::RemoveOutLink, Effect::Clean { operation_id, keep }]
}

/// Finishes a clean, either continuing into an update or returning to an
/// idle-ish phase. Shared by the `cleaned` report and `CleanupNotNeeded`.
fn finish_cleaning(
    state: &mut State,
    ctx: &Context,
    result: CleanupResult,
    effects: &mut Vec<Effect>,
) {
    let then_update = state
        .cleanup_run
        .as_ref()
        .is_some_and(|run| run.then_update);
    state.last_cleanup = Some(result);
    state.cleanup_run = None;
    state.awaiting_password = false;
    effects.push(Effect::ReadGenerations);
    if then_update {
        start_update(state, ctx, effects);
    } else if state.relation == Relation::Behind {
        // Check the relation before a stale blocker: up to date (or
        // anything else) goes idle even if a blocker was recorded earlier.
        state.phase = if state.blocker.is_some() {
            Phase::Blocked
        } else {
            Phase::Available
        };
    } else {
        state.phase = Phase::Idle;
    }
}

fn notify_text(state: &State, ctx: &Context) -> (String, String) {
    match state.phase {
        Phase::Available if state.ready => (
            "Update is ready to install".to_string(),
            "Choose when to install it.".to_string(),
        ),
        Phase::Available => (
            "System update available".to_string(),
            "An update is available.".to_string(),
        ),
        Phase::Blocked => (
            "Update is waiting for your checkout".to_string(),
            "An update needs your attention.".to_string(),
        ),
        Phase::Done if restored_generation(state).is_some() => {
            let rolled_back = state
                .operation
                .as_ref()
                .is_some_and(|operation| operation.rolled_back);
            let title = if rolled_back {
                "Previous system restored"
            } else if state.restart_required {
                "Restart to finish the roll back"
            } else {
                "Generation restored"
            };
            (title.to_string(), "The roll back finished.".to_string())
        }
        Phase::Done => match operation_kind(state) {
            OperationKind::Update => {
                let rolled_back = state
                    .operation
                    .as_ref()
                    .is_some_and(|operation| operation.rolled_back);
                if rolled_back {
                    (
                        "Previous system restored".to_string(),
                        "This update will not be offered again.".to_string(),
                    )
                } else {
                    (
                        "Update installed".to_string(),
                        "The update finished.".to_string(),
                    )
                }
            }
            OperationKind::Test => (
                "Test passed".to_string(),
                "Your local changes can be installed.".to_string(),
            ),
            OperationKind::Switch => {
                let rolled_back = state
                    .operation
                    .as_ref()
                    .is_some_and(|operation| operation.rolled_back);
                if rolled_back {
                    (
                        "Previous system restored".to_string(),
                        "Your local changes are no longer installed.".to_string(),
                    )
                } else if state.restart_required && state.pending_boot.is_some() {
                    (
                        "Restart to finish the switch".to_string(),
                        "The changes take effect after a restart.".to_string(),
                    )
                } else {
                    (
                        "Changes installed".to_string(),
                        "The system now runs your local changes.".to_string(),
                    )
                }
            }
        },
        Phase::Failed
            if restored_generation(state).is_some()
                || state.failure.as_ref().map(|failure| failure.stage)
                    == Some(FailureStage::RollBack) =>
        {
            (
                "Roll back failed".to_string(),
                "The previous system was not restored.".to_string(),
            )
        }
        Phase::Failed => match operation_kind(state) {
            OperationKind::Update => (
                "Update failed".to_string(),
                "The update failed.".to_string(),
            ),
            OperationKind::Test => (
                "Test failed".to_string(),
                "The test of your local changes failed.".to_string(),
            ),
            OperationKind::Switch => (
                "Switch failed".to_string(),
                "Switching to your local changes failed.".to_string(),
            ),
        },
        Phase::Setup if ctx.preset && state.setup.error.is_some() => (
            "Could not read your configuration".to_string(),
            "Open the updater to see what is wrong.".to_string(),
        ),
        Phase::Setup => (
            "Set up system updates".to_string(),
            "Choose the folder with your configuration.".to_string(),
        ),
        _ => ("Flake updater".to_string(), String::new()),
    }
}

// --- Event::Started ----------------------------------------------------

fn handle_started(state: &mut State, ctx: &Context) -> Vec<Effect> {
    let mut effects = vec![Effect::ReadGenerations];
    let rebooted = state.boot_id != ctx.boot_id;
    if rebooted {
        state.pending_boot = None;
        state.restart_required = false;
    }
    state.boot_id = ctx.boot_id.clone();

    let selection_ok = state.selection.is_some() && ctx.selection_valid;
    if !selection_ok {
        state.phase = Phase::Setup;
        state.setup.busy = true;
        if ctx.preset {
            state.popup = Popup::None;
            effects.push(Effect::CheckFolder {
                path: String::new(),
                configuration: String::new(),
            });
        } else {
            state.popup = Popup::Held;
            effects.push(Effect::FindFolders);
            effects.push(Effect::ProbeFullscreen);
        }
    } else if state.phase == Phase::Setup {
        state.phase = Phase::Idle;
    } else {
        match state.phase {
            // roll_back_available and recorded_id survive a reboot; see
            // the migration below for what that enables.
            Phase::Idle | Phase::Available | Phase::Blocked | Phase::Failed => {}
            Phase::Ready => {}
            Phase::Preparing => {
                state.phase = Phase::Available;
                maybe_hold(state, &mut effects);
            }
            Phase::Building => {
                if operation_kind(state) == OperationKind::Update {
                    state.phase = Phase::Available;
                    maybe_hold(state, &mut effects);
                } else {
                    // A local build does not survive a restart, and does
                    // not raise the popup: there is nothing to retry.
                    state.phase = resting_phase(state);
                    state.operation = None;
                }
            }
            Phase::Activating => {
                let operation_id = state
                    .operation
                    .as_ref()
                    .map(|operation| operation.id.clone())
                    .unwrap_or_default();
                effects.push(Effect::PollActivation { operation_id });
            }
            Phase::RollingBack => {
                let operation_id = state
                    .operation
                    .as_ref()
                    .and_then(|operation| operation.roll_back_id.clone())
                    .unwrap_or_default();
                effects.push(Effect::PollActivation { operation_id });
            }
            Phase::Done => {
                if rebooted {
                    state.phase = Phase::Idle;
                    state.popup = Popup::None;
                    state.focus = false;
                    state.notified = false;
                }
            }
            Phase::Cleaning => {
                if rebooted {
                    state.phase = if state.target.is_some() {
                        Phase::Available
                    } else {
                        Phase::Idle
                    };
                    state.popup = Popup::Held;
                } else {
                    let operation_id = state
                        .cleanup_run
                        .as_ref()
                        .map(|run| run.operation_id.clone())
                        .unwrap_or_default();
                    effects.push(Effect::PollActivation { operation_id });
                }
            }
            Phase::Setup => {}
        }
    }

    // An older daemon tracked a roll back offer only on the operation
    // itself; migrate it onto `rollback` so it is not orphaned. Only on
    // the same boot: after an actual reboot, the helper's record in /run
    // is gone, so offering it here would only let the user hit "Roll
    // back" and have it fail.
    if !rebooted
        && state.rollback.is_none()
        && state
            .operation
            .as_ref()
            .is_some_and(|operation| operation.roll_back_available)
    {
        state.rollback = state.operation.clone();
    }

    state.next_check = state.next_check.min(ctx.now + 60);
    match state.popup {
        Popup::Show => effects.push(Effect::EnsureApp),
        Popup::None if ctx.ui == Ui::Panel => effects.push(Effect::ClosePanel),
        _ => {}
    }
    effects
}

// --- Event::Tick ---------------------------------------------------------

fn handle_tick(state: &mut State, ctx: &Context) -> Vec<Effect> {
    let mut effects = Vec::new();
    match state.phase {
        Phase::Idle | Phase::Available | Phase::Blocked => {
            if let Some(snoozed_until) = state.snoozed_until {
                // A running snooze stays quiet even if `next_check` (set
                // independently, e.g. clamped on a restart) has passed.
                if ctx.now >= snoozed_until {
                    state.snoozed_until = None;
                    push_check(state, ctx, &mut effects);
                }
            } else if ctx.now >= state.next_check {
                push_check(state, ctx, &mut effects);
            }
        }
        Phase::Done => {
            if ctx.now >= state.next_check && state.popup == Popup::None {
                state.phase = Phase::Idle;
                push_check(state, ctx, &mut effects);
            }
        }
        Phase::Failed => {
            if ctx.now >= state.next_check && state.popup == Popup::None {
                // A failed local operation with nothing to roll back must
                // not nag: it rests instead of re-holding the popup.
                let local_nothing_to_roll_back = operation_kind(state) != OperationKind::Update
                    && !state
                        .operation
                        .as_ref()
                        .is_some_and(|operation| operation.roll_back_available);
                if local_nothing_to_roll_back {
                    state.phase = resting_phase(state);
                    push_check(state, ctx, &mut effects);
                } else {
                    state.next_check = ctx.now + ctx.interval_seconds;
                    maybe_hold(state, &mut effects);
                }
            }
        }
        Phase::Setup
            if ctx.preset
                && !state.setup.busy
                && ctx.now >= state.next_check
                && state.setup.error.is_none() =>
        {
            state.setup.busy = true;
            effects.push(Effect::CheckFolder {
                path: String::new(),
                configuration: String::new(),
            });
        }
        _ => {}
    }
    if state.popup == Popup::Show {
        inspect_local(state, &mut effects);
    }
    effects
}

// --- Event::Invoke ---------------------------------------------------------

fn handle_invoke(
    state: &mut State,
    ctx: &Context,
    action: Action,
) -> Result<Vec<Effect>, InvalidAction> {
    match action {
        Action::Show => {
            state.popup = Popup::Show;
            state.focus = true;
            state.notified = false;
            let mut effects = vec![Effect::OpenApp];
            if state.rollback.is_some() {
                effects.push(Effect::ReadGenerations);
            }
            inspect_local(state, &mut effects);
            Ok(effects)
        }
        Action::Hide => {
            let mut effects = Vec::new();
            if state.phase == Phase::Setup && state.selection.is_some() && ctx.selection_valid {
                state.phase = Phase::Idle;
            }
            close_popup(state, ctx, &mut effects);
            Ok(effects)
        }
        Action::Check => match state.phase {
            Phase::Idle | Phase::Available | Phase::Blocked => {
                let mut effects = Vec::new();
                push_check(state, ctx, &mut effects);
                Ok(effects)
            }
            Phase::Setup if ctx.preset => {
                state.setup.busy = true;
                Ok(vec![Effect::CheckFolder {
                    path: String::new(),
                    configuration: String::new(),
                }])
            }
            _ => Err(InvalidAction(action)),
        },
        Action::Setup => {
            let valid = !ctx.preset
                && matches!(
                    state.phase,
                    Phase::Setup | Phase::Idle | Phase::Available | Phase::Blocked
                );
            if !valid {
                return Err(InvalidAction(action));
            }
            state.phase = Phase::Setup;
            state.setup = SetupState {
                busy: true,
                ..Default::default()
            };
            state.target = None;
            state.popup = Popup::Show;
            state.focus = true;
            state.notified = false;
            Ok(vec![Effect::FindFolders, Effect::OpenApp])
        }
        Action::Update => {
            let valid = (state.phase == Phase::Available && !state.ready)
                || (state.phase == Phase::Idle && state.target.is_some());
            if !valid {
                return Err(InvalidAction(action));
            }
            state.last_cleanup = None;
            let mut effects = Vec::new();
            start_update(state, ctx, &mut effects);
            Ok(effects)
        }
        Action::Install => {
            if !state.ready {
                return Err(InvalidAction(action));
            }
            let operation_id = state
                .operation
                .as_ref()
                .map(|operation| operation.id.clone())
                .unwrap_or_default();
            let toplevel = state
                .operation
                .as_ref()
                .and_then(|operation| operation.toplevel.clone())
                .unwrap_or_default();
            if let Some(operation) = state.operation.as_mut() {
                operation.at_boot = false;
            }
            state.phase = Phase::Activating;
            state.awaiting_password = ctx.kind == TargetKind::Nixos;
            Ok(vec![Effect::Activate {
                operation_id,
                toplevel,
                at_boot: false,
            }])
        }
        Action::InstallAtBoot => {
            if !state.ready || ctx.kind != TargetKind::Nixos {
                return Err(InvalidAction(action));
            }
            let operation_id = state
                .operation
                .as_ref()
                .map(|operation| operation.id.clone())
                .unwrap_or_default();
            let toplevel = state
                .operation
                .as_ref()
                .and_then(|operation| operation.toplevel.clone())
                .unwrap_or_default();
            if let Some(operation) = state.operation.as_mut() {
                operation.at_boot = true;
            }
            state.phase = Phase::Activating;
            state.awaiting_password = true;
            Ok(vec![Effect::Activate {
                operation_id,
                toplevel,
                at_boot: true,
            }])
        }
        Action::Cancel => {
            if state.phase != Phase::Building {
                return Err(InvalidAction(action));
            }
            state.cancelling = true;
            Ok(vec![Effect::CancelBuild])
        }
        Action::Test | Action::Switch => {
            if !local_work_allowed(state) {
                return Err(InvalidAction(action));
            }
            let kind = if action == Action::Test {
                OperationKind::Test
            } else {
                OperationKind::Switch
            };
            let revision = state
                .local
                .as_ref()
                .map(|local| local.head.clone())
                .unwrap_or_default();
            let target = Target {
                revision,
                commits: Vec::new(),
                commits_total: 0,
            };
            state.operation = Some(new_operation(state, ctx, kind, target));
            state.failure = None;
            state.last_cleanup = None;
            state.progress = None;
            state.cancelling = false;
            state.phase = Phase::Building;
            Ok(vec![Effect::BuildLocal {
                test: action == Action::Test,
            }])
        }
        Action::Retry => handle_retry(state, ctx, action),
        Action::RollBack => {
            let Some(source) = roll_back_source(state) else {
                return Err(InvalidAction(action));
            };
            state.operation = Some(source);
            // The helper's rollback.json is keyed by whichever activation
            // attempt actually recorded it (recorded_id), not necessarily
            // the current attempt's own ID.
            let failed_operation_id = state
                .operation
                .as_ref()
                .map(|operation| {
                    operation
                        .recorded_id
                        .clone()
                        .unwrap_or_else(|| operation.id.clone())
                })
                .unwrap_or_default();
            let roll_back_id = ctx.fresh_id.clone();
            if let Some(operation) = state.operation.as_mut() {
                operation.roll_back_id = Some(roll_back_id.clone());
            }
            state.phase = Phase::RollingBack;
            state.awaiting_password = ctx.kind == TargetKind::Nixos;
            state.failure = None;
            Ok(vec![Effect::RollBack {
                operation_id: roll_back_id,
                failed_operation_id,
            }])
        }
        Action::RollBackTo(number) => {
            let Some(operation) = roll_back_source(state)
                .and_then(|source| restore_operation(state, ctx, &source, number))
            else {
                return Err(InvalidAction(action));
            };
            let effect = Effect::Activate {
                operation_id: operation.id.clone(),
                toplevel: operation.toplevel.clone().unwrap_or_default(),
                at_boot: false,
            };
            state.operation = Some(operation);
            state.failure = None;
            state.last_cleanup = None;
            state.phase = Phase::Activating;
            state.awaiting_password = ctx.kind == TargetKind::Nixos;
            Ok(vec![effect])
        }
        Action::Restart => {
            if state.phase != Phase::Done || !state.restart_required {
                return Err(InvalidAction(action));
            }
            Ok(vec![Effect::Reboot])
        }
        Action::Close => {
            if !matches!(state.phase, Phase::Done | Phase::Failed) {
                return Err(InvalidAction(action));
            }
            state.phase = if operation_kind(state) == OperationKind::Update {
                Phase::Idle
            } else {
                resting_phase(state)
            };
            let mut effects = Vec::new();
            close_popup(state, ctx, &mut effects);
            effects.push(Effect::CloseNotification);
            effects.push(Effect::RemoveOutLink);
            Ok(effects)
        }
        Action::Later1h | Action::Later4h | Action::LaterTomorrow => {
            if !matches!(state.phase, Phase::Available | Phase::Blocked) {
                return Err(InvalidAction(action));
            }
            state.snoozed_until = Some(match action {
                Action::Later1h => ctx.now + 3600,
                Action::Later4h => ctx.now + 14400,
                _ => ctx.tomorrow,
            });
            let mut effects = Vec::new();
            close_popup(state, ctx, &mut effects);
            effects.push(Effect::CloseNotification);
            Ok(effects)
        }
        Action::Clean(keep) => {
            if !matches!(state.phase, Phase::Idle | Phase::Available | Phase::Blocked) {
                return Err(InvalidAction(action));
            }
            Ok(start_clean(state, ctx, keep, false))
        }
        Action::UpdateClean(keep) => {
            let valid = (state.phase == Phase::Available && !state.ready)
                || (state.phase == Phase::Idle && state.target.is_some());
            if !valid {
                return Err(InvalidAction(action));
            }
            Ok(start_clean(state, ctx, keep, true))
        }
        Action::SkipClean => {
            let valid = state.phase == Phase::Failed
                && state.failure.as_ref().map(|failure| failure.stage) == Some(FailureStage::Clean)
                && state
                    .cleanup_run
                    .as_ref()
                    .is_some_and(|run| run.then_update);
            if !valid {
                return Err(InvalidAction(action));
            }
            state.failure = None;
            state.cleanup_run = None;
            let mut effects = Vec::new();
            start_update(state, ctx, &mut effects);
            Ok(effects)
        }
    }
}

fn handle_retry(
    state: &mut State,
    ctx: &Context,
    action: Action,
) -> Result<Vec<Effect>, InvalidAction> {
    if state.phase != Phase::Failed {
        return Err(InvalidAction(action));
    }
    let Some(stage) = state.failure.as_ref().map(|failure| failure.stage) else {
        return Err(InvalidAction(action));
    };
    let target_revision = state
        .operation
        .as_ref()
        .map(|operation| operation.target.revision.clone())
        .unwrap_or_default();
    match stage {
        FailureStage::Prepare => {
            state.phase = Phase::Preparing;
            state.failure = None;
            Ok(vec![Effect::Prepare {
                target: target_revision,
            }])
        }
        FailureStage::Build => {
            state.phase = Phase::Building;
            state.failure = None;
            Ok(vec![build_effect(state)])
        }
        FailureStage::Authorize | FailureStage::Activate => {
            let new_id = ctx.fresh_id.clone();
            let toplevel = state
                .operation
                .as_ref()
                .and_then(|operation| operation.toplevel.clone())
                .unwrap_or_default();
            // A retry keeps whether this was an at-boot install.
            let at_boot = state
                .operation
                .as_ref()
                .is_some_and(|operation| operation.at_boot);
            if let Some(operation) = state.operation.as_mut() {
                operation.id = new_id.clone();
                // A new activation attempt invalidates any roll back ID
                // recorded for the previous one.
                operation.roll_back_id = None;
            }
            state.phase = Phase::Activating;
            state.awaiting_password = ctx.kind == TargetKind::Nixos;
            state.failure = None;
            Ok(vec![Effect::Activate {
                operation_id: new_id,
                toplevel,
                at_boot,
            }])
        }
        FailureStage::RollBack => {
            // recorded_id (falling back to operation.id) stays the ID the
            // helper's rollback.json holds across any number of retries.
            let failed_operation_id = state
                .operation
                .as_ref()
                .map(|operation| {
                    operation
                        .recorded_id
                        .clone()
                        .unwrap_or_else(|| operation.id.clone())
                })
                .unwrap_or_default();
            let roll_back_id = ctx.fresh_id.clone();
            if let Some(operation) = state.operation.as_mut() {
                operation.roll_back_id = Some(roll_back_id.clone());
            }
            state.phase = Phase::RollingBack;
            state.awaiting_password = ctx.kind == TargetKind::Nixos;
            state.failure = None;
            Ok(vec![Effect::RollBack {
                operation_id: roll_back_id,
                failed_operation_id,
            }])
        }
        FailureStage::Clean => {
            let new_id = ctx.fresh_id.clone();
            let keep = state
                .cleanup_run
                .as_ref()
                .map(|run| run.keep)
                .unwrap_or(MIN_KEEP);
            if let Some(run) = state.cleanup_run.as_mut() {
                run.operation_id = new_id.clone();
            }
            state.phase = Phase::Cleaning;
            state.awaiting_password = ctx.kind == TargetKind::Nixos;
            state.failure = None;
            Ok(vec![Effect::Clean {
                operation_id: new_id,
                keep,
            }])
        }
    }
}

// --- Checks ----------------------------------------------------------------

/// Whether a check result still matches the ready build (same revision,
/// same running toplevel, still a relation that implies a build is on
/// offer).
fn ready_build_still_matches(
    state: &State,
    report: &flake_updater_contracts::state::CheckReport,
) -> bool {
    if !matches!(
        report.relation,
        Relation::Behind | Relation::UnknownRevision | Relation::UnknownCommit
    ) {
        return false;
    }
    let Some(operation) = state.operation.as_ref() else {
        return false;
    };
    let Some(target) = report.target.as_ref() else {
        return false;
    };
    target.revision == operation.target.revision
        && operation.previous_toplevel.as_deref() == Some(report.running.toplevel.as_str())
}

fn handle_check_finished(
    state: &mut State,
    ctx: &Context,
    result: Result<flake_updater_contracts::state::CheckReport, String>,
) -> Vec<Effect> {
    if !matches!(state.phase, Phase::Idle | Phase::Available | Phase::Blocked) {
        // The result no longer applies, but it must not stall: repeat it
        // right away instead of waiting for the next interval. A failed
        // update instead uses next_check as the timer for its popup, so
        // leave it alone there to avoid reopening the popup within seconds.
        state.checking = false;
        if state.phase != Phase::Failed || operation_kind(state) != OperationKind::Update {
            state.next_check = ctx.now;
        }
        return Vec::new();
    }
    state.checking = false;
    let mut effects = Vec::new();
    match result {
        Err(message) => {
            state.last_check_error = Some(message);
            state.next_check = ctx.now + ctx.interval_seconds.min(900);
        }
        Ok(report) => {
            state.last_check = Some(ctx.now);
            state.last_check_error = None;
            let keep_ready = state.ready && ready_build_still_matches(state, &report);
            state.running = Some(report.running);
            state.searched = report.searched;
            if let Some(identified) = report.identified {
                push_activation(state, identified);
            }
            if keep_ready {
                state.relation = report.relation;
                state.target = report.target;
                state.blocker = None;
                state.phase = Phase::Available;
                let snoozed = state.snoozed_until.is_some_and(|until| ctx.now < until);
                if !snoozed && state.popup == Popup::None {
                    maybe_hold(state, &mut effects);
                } else if state.popup == Popup::Held && state.notified {
                    let (title, body) = notify_text(state, ctx);
                    effects.push(Effect::Notify { title, body });
                }
            } else {
                let was_ready = state.ready;
                if was_ready {
                    state.ready = false;
                    state.operation = None;
                }
                state.relation = report.relation;
                state.blocker = report.blocker.clone();
                match report.relation {
                    Relation::UpToDate
                    | Relation::Diverged
                    | Relation::UnknownRevision
                    | Relation::UnknownCommit => {
                        state.target = report.target;
                        effects.push(Effect::CloseNotification);
                        if state.popup == Popup::Held {
                            state.popup = Popup::None;
                            state.focus = false;
                            state.notified = false;
                        }
                        state.phase = Phase::Idle;
                    }
                    Relation::Behind => {
                        let skipped = report
                            .target
                            .as_ref()
                            .zip(state.skipped_revision.as_ref())
                            .is_some_and(|(target, skip)| &target.revision == skip);
                        if skipped {
                            state.target = None;
                            state.phase = Phase::Idle;
                        } else {
                            state.target = report.target;
                            if let Some(blocker) = report.blocker {
                                state.phase = Phase::Blocked;
                                state.blocker = Some(blocker);
                            } else {
                                state.phase = Phase::Available;
                            }
                            let snoozed = state.snoozed_until.is_some_and(|until| ctx.now < until);
                            if !snoozed && state.popup == Popup::None {
                                maybe_hold(state, &mut effects);
                            } else if state.popup == Popup::Held && state.notified {
                                let (title, body) = notify_text(state, ctx);
                                effects.push(Effect::Notify { title, body });
                            }
                        }
                    }
                    Relation::Unchecked => {}
                }
                // The central drop in `step()` only fires when the phase
                // leaves `Available`; a new target (or a changed running
                // system) that still ends up `Available` needs it removed
                // here instead.
                if was_ready && state.phase == Phase::Available {
                    effects.push(Effect::RemoveOutLink);
                }
            }
        }
    }
    inspect_local(state, &mut effects);
    effects
}

fn handle_prepare_finished(
    state: &mut State,
    ctx: &Context,
    result: Result<Option<Blocker>, String>,
) -> Vec<Effect> {
    if state.phase != Phase::Preparing {
        return Vec::new();
    }
    let mut effects = Vec::new();
    match result {
        Ok(None) => {
            state.phase = Phase::Building;
            let target_revision = state
                .operation
                .as_ref()
                .map(|operation| operation.target.revision.clone())
                .unwrap_or_default();
            effects.push(Effect::Build {
                target: target_revision,
            });
        }
        Ok(Some(blocker)) => {
            state.operation = None;
            enter_blocked(state, blocker, &mut effects);
        }
        Err(message) => {
            // A failed Prepare never got far enough to have a summary; one
            // is built from the operation's revisions instead.
            if let Some(operation) = state.operation.as_ref() {
                let entry = history_entry_for_operation(
                    operation,
                    ctx,
                    HistoryResult::Failed,
                    Some(message.clone()),
                );
                effects.push(Effect::RecordHistory(Box::new(entry)));
            }
            enter_failed(
                state,
                ctx,
                FailureStage::Prepare,
                message,
                Vec::new(),
                &mut effects,
            );
        }
    }
    effects
}

fn handle_build_progress(state: &mut State, progress: Progress) -> Vec<Effect> {
    if state.phase != Phase::Building {
        return Vec::new();
    }
    let previous_percent = state
        .progress
        .as_ref()
        .map_or(0, |progress| progress.percent);
    state.progress = Some(Progress {
        percent: progress.percent.max(previous_percent),
        text: progress.text,
    });
    Vec::new()
}

/// Shared by a plain `Err(Cancelled)` and an `Ok` result that arrives while
/// cancelling: both end the operation the same way, for updates too.
fn cancel_build(state: &mut State) {
    state.cancelling = false;
    state.progress = None;
    state.phase = if operation_kind(state) == OperationKind::Update {
        Phase::Available
    } else {
        resting_phase(state)
    };
    state.operation = None;
}

fn handle_build_finished(
    state: &mut State,
    ctx: &Context,
    result: Result<BuildOutcome, BuildFailure>,
) -> Vec<Effect> {
    if state.phase != Phase::Building {
        return Vec::new();
    }
    let mut effects = Vec::new();
    if state.cancelling && result.is_ok() {
        cancel_build(state);
        return effects;
    }
    match result {
        Ok(outcome) => match operation_kind(state) {
            OperationKind::Update => {
                handle_update_build_finished(state, ctx, outcome, &mut effects);
            }
            OperationKind::Test => handle_test_build_finished(state, ctx, outcome, &mut effects),
            OperationKind::Switch => {
                handle_switch_build_finished(state, ctx, outcome, &mut effects);
            }
        },
        Err(BuildFailure::Cancelled) => cancel_build(state),
        Err(BuildFailure::Failed { message, log }) => {
            state.cancelling = false;
            state.progress = None;
            if operation_kind(state) == OperationKind::Test {
                state.tested = None;
            } else if let Some(operation) = state.operation.as_ref() {
                let entry = history_entry_for_operation(
                    operation,
                    ctx,
                    HistoryResult::Failed,
                    Some(message.clone()),
                );
                effects.push(Effect::RecordHistory(Box::new(entry)));
            }
            enter_failed(state, ctx, FailureStage::Build, message, log, &mut effects);
        }
    }
    effects
}

fn handle_update_build_finished(
    state: &mut State,
    ctx: &Context,
    outcome: BuildOutcome,
    effects: &mut Vec<Effect>,
) {
    let last_cleanup = state.last_cleanup.clone();
    let (target_revision, operation_id, tree) = {
        let Some(operation) = state.operation.as_mut() else {
            return;
        };
        operation.toplevel = Some(outcome.toplevel.clone());
        operation.previous_toplevel = Some(outcome.previous_toplevel.clone());
        operation.summary = Some(Summary {
            old_revision: operation.old_revision.clone(),
            new_revision: operation.target.revision.clone(),
            commits: operation.target.commits.clone(),
            commits_total: operation.target.commits_total,
            closure: outcome.closure.clone(),
            downloaded_bytes: outcome.downloaded_bytes,
            failed_units: Vec::new(),
            cleanup: last_cleanup,
        });
        (
            operation.target.revision.clone(),
            operation.id.clone(),
            operation.tree.clone(),
        )
    };
    state.progress = None;
    // A toplevel that differs from the one running, or a pending boot
    // pointing the profile elsewhere, both mean the profile is not already
    // at this build and activation is still needed.
    let needs_activation =
        outcome.toplevel != outcome.previous_toplevel || state.pending_boot.is_some();
    if !needs_activation {
        // A rebuild of a different revision than the offer's drops it; the
        // same revision (e.g. after Close) keeps it.
        if state
            .rollback
            .as_ref()
            .is_some_and(|rollback| rollback.target.revision != target_revision)
        {
            end_rollback_offer(state);
        }
        if let Some(operation) = state.operation.as_ref() {
            let entry = history_entry_for_operation(operation, ctx, HistoryResult::Installed, None);
            effects.push(Effect::RecordHistory(Box::new(entry)));
        }
        push_activation(
            state,
            ActivationRecord {
                toplevel: outcome.toplevel,
                revision: target_revision,
                tree,
            },
        );
        enter_done(state, ctx, effects);
        effects.push(Effect::RemoveOutLink);
        effects.push(Effect::RestartDaemon);
    } else if operation_kind(state) == OperationKind::Update && ctx.review {
        state.ready = true;
        state.phase = Phase::Available;
        state.snoozed_until = None;
        maybe_hold(state, effects);
    } else {
        state.phase = Phase::Activating;
        state.awaiting_password = ctx.kind == TargetKind::Nixos;
        effects.push(Effect::Activate {
            operation_id,
            toplevel: outcome.toplevel,
            at_boot: false,
        });
    }
}

/// A switch's revision and tree come from the build result, never from
/// `state.local`: copy them into the operation before the normal path.
fn handle_switch_build_finished(
    state: &mut State,
    ctx: &Context,
    outcome: BuildOutcome,
    effects: &mut Vec<Effect>,
) {
    if let Some(local) = outcome.local.clone()
        && let Some(operation) = state.operation.as_mut()
    {
        operation.target.revision = local.revision;
        // A missing tree means the files changed during the build; the
        // empty string can never match a commit, so the next check reports
        // Diverged instead of calling the running (edited) system up to date.
        operation.tree = Some(local.tree.unwrap_or_default());
    }
    handle_update_build_finished(state, ctx, outcome, effects);
}

fn handle_test_build_finished(
    state: &mut State,
    ctx: &Context,
    outcome: BuildOutcome,
    effects: &mut Vec<Effect>,
) {
    state.progress = None;
    let tree = outcome.local.as_ref().and_then(|local| local.tree.clone());
    match tree {
        Some(tree) => {
            state.tested = Some(tree);
            if let Some(operation) = state.operation.as_mut() {
                operation.toplevel = Some(outcome.toplevel.clone());
                operation.summary = Some(Summary {
                    old_revision: operation.old_revision.clone(),
                    new_revision: operation.target.revision.clone(),
                    commits: Vec::new(),
                    commits_total: 0,
                    closure: outcome.closure.clone(),
                    downloaded_bytes: outcome.downloaded_bytes,
                    failed_units: Vec::new(),
                    cleanup: None,
                });
            }
            // A test keeps the out-link and never restarts the daemon:
            // nothing was activated.
            enter_done(state, ctx, effects);
        }
        None => {
            state.tested = None;
            enter_failed(
                state,
                ctx,
                FailureStage::Build,
                "The files changed during the test.".to_string(),
                Vec::new(),
                effects,
            );
        }
    }
}

// --- Activation --------------------------------------------------------

fn handle_activation_started(state: &mut State) -> Vec<Effect> {
    if matches!(
        state.phase,
        Phase::Activating | Phase::RollingBack | Phase::Cleaning
    ) {
        state.awaiting_password = false;
    }
    Vec::new()
}

fn handle_activation_refused(
    state: &mut State,
    ctx: &Context,
    message: String,
    no_agent: bool,
) -> Vec<Effect> {
    let mut effects = Vec::new();
    let stage = match state.phase {
        Phase::Activating => Some(FailureStage::Authorize),
        Phase::Cleaning => Some(FailureStage::Clean),
        Phase::RollingBack => Some(FailureStage::RollBack),
        _ => None,
    };
    let Some(stage) = stage else {
        return effects;
    };
    state.awaiting_password = false;
    if no_agent && ctx.ui == Ui::Panel {
        state.password_agent = true;
    }
    enter_failed(state, ctx, stage, message, Vec::new(), &mut effects);
    if stage == FailureStage::Clean {
        effects.push(Effect::ReadGenerations);
    }
    effects
}

fn handle_activation_reported(
    state: &mut State,
    ctx: &Context,
    report: Option<ActivationReport>,
    current_toplevel: String,
    restart_required: bool,
) -> Vec<Effect> {
    let mut effects = Vec::new();
    match state.phase {
        Phase::Activating => {
            handle_activating_report(
                state,
                ctx,
                report,
                current_toplevel,
                restart_required,
                &mut effects,
            );
        }
        Phase::RollingBack => {
            handle_rolling_back_report(state, ctx, report, restart_required, &mut effects);
        }
        Phase::Cleaning => {
            handle_cleaning_report(state, ctx, report, &mut effects);
        }
        _ => {}
    }
    effects
}

fn finish_activation(
    state: &mut State,
    ctx: &Context,
    report: &ActivationReport,
    restart_required: bool,
    effects: &mut Vec<Effect>,
) {
    let last_cleanup = state.last_cleanup.clone();
    let (toplevel, revision, tree) = {
        let Some(operation) = state.operation.as_mut() else {
            return;
        };
        record_profile_change(operation, &report.operation_id, report.profile_changed);
        if let Some(summary) = operation.summary.as_mut() {
            summary.failed_units = report.failed_units.clone();
            summary.cleanup = last_cleanup;
        }
        (
            operation.toplevel.clone().unwrap_or_default(),
            operation.target.revision.clone(),
            operation.tree.clone(),
        )
    };
    state.restart_required = restart_required;
    // A local switch keeps any running snooze: it was not the update it
    // snoozed.
    if operation_kind(state) == OperationKind::Update {
        state.snoozed_until = None;
    }
    // A report that changed the profile leaves a lasting roll back offer,
    // including a failed activation handled elsewhere.
    if report.profile_changed {
        set_rollback_offer(state);
    }
    let history_result = if report.outcome == Some(ActivationOutcome::NextBoot) {
        HistoryResult::NextBoot
    } else {
        HistoryResult::Installed
    };
    if let Some(operation) = state.operation.as_ref() {
        let entry = history_entry_for_operation(operation, ctx, history_result, None);
        effects.push(Effect::RecordHistory(Box::new(entry)));
    }
    // Only a restored generation can have an unknown revision.
    if !revision.is_empty() || restored_generation(state).is_none() {
        push_activation(
            state,
            ActivationRecord {
                toplevel,
                revision,
                tree,
            },
        );
    }
    enter_done(state, ctx, effects);
    effects.push(Effect::RemoveOutLink);
    effects.push(Effect::RestartDaemon);
}

fn handle_activating_report(
    state: &mut State,
    ctx: &Context,
    report: Option<ActivationReport>,
    current_toplevel: String,
    restart_required: bool,
    effects: &mut Vec<Effect>,
) {
    match report {
        Some(report)
            if matches!(
                report.outcome,
                Some(ActivationOutcome::Switched) | Some(ActivationOutcome::SwitchedWithFailures)
            ) =>
        {
            // Activating now, rather than at the next boot, means the
            // profile no longer points at an earlier pending boot.
            state.pending_boot = None;
            finish_activation(state, ctx, &report, restart_required, effects);
        }
        Some(report) if report.outcome == Some(ActivationOutcome::NextBoot) => {
            let revision = state
                .operation
                .as_ref()
                .map(|operation| operation.target.revision.clone())
                .unwrap_or_default();
            state.pending_boot = Some(PendingBoot {
                boot_id: ctx.boot_id.clone(),
                revision,
            });
            finish_activation(state, ctx, &report, true, effects);
        }
        Some(report) if report.outcome == Some(ActivationOutcome::Failed) => {
            if let Some(operation) = state.operation.as_mut() {
                record_profile_change(operation, &report.operation_id, report.profile_changed);
            }
            // A failed activation that still changed the profile leaves
            // the roll back offer too.
            if report.profile_changed {
                set_rollback_offer(state);
            }
            let message = report.message.clone().unwrap_or_default();
            if let Some(operation) = state.operation.as_ref() {
                let entry = history_entry_for_operation(
                    operation,
                    ctx,
                    HistoryResult::Failed,
                    Some(message.clone()),
                );
                effects.push(Effect::RecordHistory(Box::new(entry)));
            }
            enter_failed(
                state,
                ctx,
                FailureStage::Activate,
                message,
                report.log,
                effects,
            );
        }
        Some(_) => {}
        None => {
            let matches_current = state
                .operation
                .as_ref()
                .and_then(|operation| operation.toplevel.as_deref())
                == Some(current_toplevel.as_str());
            if matches_current {
                // Nothing was activated, but it was already there.
                state.pending_boot = None;
                state.restart_required = restart_required;
                // Record the change against this operation's own id.
                if let Some(operation) = state.operation.as_mut() {
                    operation.recorded_id = Some(operation.id.clone());
                    operation.roll_back_available = true;
                }
                set_rollback_offer(state);
                if let Some(operation) = state.operation.as_ref() {
                    let entry =
                        history_entry_for_operation(operation, ctx, HistoryResult::Installed, None);
                    effects.push(Effect::RecordHistory(Box::new(entry)));
                }
                enter_done(state, ctx, effects);
            } else {
                let message = "The activation report is missing.".to_string();
                if let Some(operation) = state.operation.as_ref() {
                    let entry = history_entry_for_operation(
                        operation,
                        ctx,
                        HistoryResult::Failed,
                        Some(message.clone()),
                    );
                    effects.push(Effect::RecordHistory(Box::new(entry)));
                }
                enter_failed(
                    state,
                    ctx,
                    FailureStage::Activate,
                    message,
                    Vec::new(),
                    effects,
                );
            }
        }
    }
}

fn handle_rolling_back_report(
    state: &mut State,
    ctx: &Context,
    report: Option<ActivationReport>,
    restart_required: bool,
    effects: &mut Vec<Effect>,
) {
    match report {
        Some(report)
            if matches!(
                report.outcome,
                Some(ActivationOutcome::Switched)
                    | Some(ActivationOutcome::SwitchedWithFailures)
                    | Some(ActivationOutcome::NextBoot)
            ) =>
        {
            let next_boot = report.outcome == Some(ActivationOutcome::NextBoot);
            let (undone_revision, old_revision) = {
                let Some(operation) = state.operation.as_mut() else {
                    return;
                };
                operation.rolled_back = true;
                operation.roll_back_available = false;
                (
                    operation.target.revision.clone(),
                    operation.old_revision.clone().unwrap_or_default(),
                )
            };
            // A local tree is not a commit to skip; only an update's
            // revision is.
            if operation_kind(state) == OperationKind::Update
                && restored_generation(state).is_none()
            {
                state.skipped_revision = Some(undone_revision);
            }
            // The profile now points at the system from before the
            // rolled-back operation (old_revision), not the one it just
            // undid; a running check must compare against that once it
            // takes effect. An empty revision (unknown) is turned into no
            // assumption by `check_effect`.
            if next_boot {
                state.pending_boot = Some(PendingBoot {
                    boot_id: ctx.boot_id.clone(),
                    revision: old_revision,
                });
            } else {
                state.pending_boot = None;
            }
            state.restart_required = next_boot || restart_required;
            // A roll back that ran, successfully, ends the offer.
            state.rollback = None;
            let history_result = if next_boot {
                HistoryResult::NextBoot
            } else {
                HistoryResult::Installed
            };
            if let Some(operation) = state.operation.as_ref() {
                let entry = history_entry_for_roll_back(operation, ctx, history_result, None);
                effects.push(Effect::RecordHistory(Box::new(entry)));
            }
            enter_done(state, ctx, effects);
            effects.push(Effect::RestartDaemon);
        }
        Some(report) if report.outcome == Some(ActivationOutcome::Failed) => {
            let message = report.message.clone().unwrap_or_default();
            if let Some(operation) = state.operation.as_ref() {
                let entry = history_entry_for_roll_back(
                    operation,
                    ctx,
                    HistoryResult::Failed,
                    Some(message.clone()),
                );
                effects.push(Effect::RecordHistory(Box::new(entry)));
            }
            enter_failed(
                state,
                ctx,
                FailureStage::RollBack,
                message,
                report.log,
                effects,
            );
        }
        Some(_) => {}
        None => {
            let message = "The roll back report is missing.".to_string();
            if let Some(operation) = state.operation.as_ref() {
                let entry = history_entry_for_roll_back(
                    operation,
                    ctx,
                    HistoryResult::Failed,
                    Some(message.clone()),
                );
                effects.push(Effect::RecordHistory(Box::new(entry)));
            }
            enter_failed(
                state,
                ctx,
                FailureStage::RollBack,
                message,
                Vec::new(),
                effects,
            );
        }
    }
}

fn handle_cleaning_report(
    state: &mut State,
    ctx: &Context,
    report: Option<flake_updater_contracts::activation::ActivationReport>,
    effects: &mut Vec<Effect>,
) {
    match report {
        Some(report) if report.outcome == Some(ActivationOutcome::Cleaned) => {
            finish_cleaning(
                state,
                ctx,
                CleanupResult {
                    removed: report.removed,
                    freed: report.freed,
                },
                effects,
            );
        }
        other => {
            let message = other
                .as_ref()
                .and_then(|report| report.message.clone())
                .unwrap_or_default();
            let log = other.map(|report| report.log).unwrap_or_default();
            enter_failed(state, ctx, FailureStage::Clean, message, log, effects);
            effects.push(Effect::ReadGenerations);
        }
    }
}

fn handle_cleanup_progress(state: &mut State, text: String) -> Vec<Effect> {
    if state.phase == Phase::Cleaning {
        state.progress = Some(Progress { percent: 0, text });
    }
    Vec::new()
}

fn handle_cleanup_not_needed(state: &mut State, ctx: &Context) -> Vec<Effect> {
    if state.phase != Phase::Cleaning {
        return Vec::new();
    }
    let mut effects = Vec::new();
    finish_cleaning(state, ctx, CleanupResult::default(), &mut effects);
    effects
}

// --- Setup -------------------------------------------------------------

fn handle_folders_found(state: &mut State, folders: Vec<String>) -> Vec<Effect> {
    if state.phase == Phase::Setup {
        state.setup.folders = folders;
        state.setup.busy = false;
    }
    Vec::new()
}

fn handle_choose(
    state: &mut State,
    ctx: &Context,
    path: String,
    configuration: String,
) -> Result<Vec<Effect>, InvalidAction> {
    match state.phase {
        Phase::Setup if !state.setup.busy => {
            if ctx.preset {
                return Err(InvalidAction(Action::Setup));
            }
            state.setup.busy = true;
            state.setup.error = None;
            state.setup.path = path.clone();
            Ok(vec![Effect::CheckFolder {
                path,
                configuration,
            }])
        }
        Phase::Idle | Phase::Available | Phase::Blocked if !ctx.preset => {
            state.phase = Phase::Setup;
            state.setup = SetupState {
                busy: true,
                path: path.clone(),
                ..Default::default()
            };
            Ok(vec![Effect::CheckFolder {
                path,
                configuration,
            }])
        }
        _ => Err(InvalidAction(Action::Setup)),
    }
}

fn handle_setup_checked(
    state: &mut State,
    ctx: &Context,
    result: Result<SetupOutcome, SetupError>,
) -> Vec<Effect> {
    if state.phase != Phase::Setup {
        return Vec::new();
    }
    let mut effects = Vec::new();
    match result {
        Ok(SetupOutcome::Ready(selection)) => {
            state.selection = Some(selection);
            state.target = None;
            state.relation = Relation::Unchecked;
            state.local = None;
            state.tested = None;
            state.setup = SetupState::default();
            state.phase = Phase::Idle;
            push_check(state, ctx, &mut effects);
        }
        Ok(SetupOutcome::PickConfiguration { path, names }) => {
            state.setup.busy = false;
            state.setup.path = path;
            state.setup.configurations = names;
            state.setup.error = None;
            maybe_hold(state, &mut effects);
        }
        Err(SetupError::Invalid(message)) => {
            state.setup.busy = false;
            state.setup.error = Some(message);
            maybe_hold(state, &mut effects);
        }
        Err(SetupError::Offline(message)) => {
            state.setup.busy = false;
            if ctx.preset {
                state.last_check_error = Some(message);
                state.next_check = ctx.now + 900;
            } else {
                state.setup.error = Some(message);
            }
        }
    }
    effects
}

// --- Fullscreen and notifications ---------------------------------------

fn handle_fullscreen(state: &mut State, ctx: &Context, fullscreen: Fullscreen) -> Vec<Effect> {
    let mut effects = Vec::new();
    match (state.popup, fullscreen) {
        // EnsureApp can run before any desktop exists (the daemon starts
        // with default.target). Fall back to held so the existing held
        // rules open it once a desktop actually answers, instead of
        // leaving a "show" popup that nothing ever opened.
        (Popup::Show, Fullscreen::NoDesktop) => {
            state.popup = Popup::Held;
            state.notified = false;
        }
        (Popup::Held, Fullscreen::Inactive) => {
            state.popup = Popup::Show;
            state.notified = false;
            effects.push(Effect::OpenApp);
        }
        (Popup::Held, Fullscreen::Active | Fullscreen::NoDesktop) => {}
        (Popup::Held, Fullscreen::Unknown) if !state.notified => {
            let (title, body) = notify_text(state, ctx);
            effects.push(Effect::Notify { title, body });
            state.notified = true;
        }
        _ => {}
    }
    effects
}

fn handle_notification_clicked(state: &mut State) -> Vec<Effect> {
    state.popup = Popup::Show;
    state.focus = true;
    state.notified = false;
    let mut effects = vec![Effect::CloseNotification, Effect::OpenApp];
    inspect_local(state, &mut effects);
    effects
}

fn handle_local_inspected(state: &mut State, changes: Option<LocalChanges>) -> Vec<Effect> {
    state.local = changes;
    Vec::new()
}

// --- Roll back offer and history --------------------------------------

/// A path other than the offer's toplevel ends it; `None` or a match keeps
/// it; ignored while an activation or roll back is in flight.
fn handle_profile_read(state: &mut State, path: Option<String>) -> Vec<Effect> {
    if matches!(state.phase, Phase::Activating | Phase::RollingBack) {
        return Vec::new();
    }
    let Some(path) = path else {
        return Vec::new();
    };
    let ends = state
        .rollback
        .as_ref()
        .is_some_and(|rollback| rollback.toplevel.as_deref() != Some(path.as_str()));
    if ends {
        end_rollback_offer(state);
    }
    Vec::new()
}

/// The helper refused a roll back because the profile was changed another
/// way. Records no history.
fn handle_roll_back_unavailable(state: &mut State, ctx: &Context, message: String) -> Vec<Effect> {
    if state.phase != Phase::RollingBack {
        return Vec::new();
    }
    let mut effects = Vec::new();
    state.awaiting_password = false;
    state.rollback = None;
    if let Some(operation) = state.operation.as_mut() {
        operation.roll_back_available = false;
    }
    enter_failed(
        state,
        ctx,
        FailureStage::RollBack,
        message,
        Vec::new(),
        &mut effects,
    );
    effects
}
