//! Executes `Effect`s returned by `flake_updater_engine::step`, turning
//! their outcomes back into `Event`s fed to the next `step` call.
//!
//! Blocking library calls (git, nix, setup) run on `spawn_blocking`, off
//! the async executor that drives the D-Bus connection and timers.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use flake_updater_activation::{ActivationError, Activator};
use flake_updater_contracts::activation::{ActivationKind, ActivationState};
use flake_updater_contracts::config::{Config, Selection, TargetKind, Ui};
use flake_updater_contracts::state::{
    ActivationRecord, BuildFailure, BuildOutcome, CheckReport, Context, Effect, Event, Fullscreen,
    LocalSource, Operation, Search,
};
use flake_updater_contracts::status::Progress;
use flake_updater_desktop::{DesktopKind, Notifier};
use flake_updater_git::Repository;
use flake_updater_nix::{CancelToken, NixTools, SystemPaths};
use flake_updater_setup::Places;
use tokio::sync::{Mutex, mpsc};

/// Everything the runner needs beyond the `Effect` itself: handles that
/// outlive a single event, and library-level configuration.
pub struct Shared {
    pub tools: NixTools,
    pub paths: SystemPaths,
    pub places: Places,
    pub activator: Activator,
    pub config: Config,
    pub state_dir: PathBuf,
    pub session: zbus::Connection,
    pub notifier: Arc<Notifier>,
    /// The token of the build currently running, if any. A fresh token is
    /// made for every build, since `CancelToken` has no way to reset.
    pub cancel: Mutex<Option<CancelToken>>,
    pub last_notification_token: Mutex<Option<String>>,
    /// A notification that `Notify` could not deliver (the notification
    /// service was not on the bus yet), retried on later ticks.
    pub pending_notification: Mutex<Option<(String, String)>>,
}

/// State fields the runner needs read access to while executing effects.
/// Cloned from `State` right before a batch of effects runs; the runner
/// never writes `State` itself, only the engine does.
#[derive(Clone, Default)]
pub struct Snapshot {
    pub selection: Option<Selection>,
    pub searched: Option<Search>,
    pub activations: Vec<ActivationRecord>,
    pub operation: Option<Operation>,
}

pub fn dispatch(
    effect: Effect,
    shared: Arc<Shared>,
    snapshot: Snapshot,
    ctx: Context,
    events: mpsc::UnboundedSender<Event>,
) {
    match effect {
        Effect::Check { assume_revision } => {
            tokio::spawn(check_effect(shared, snapshot, assume_revision, events));
        }
        Effect::Prepare { target } => {
            tokio::spawn(prepare_effect(shared, snapshot, target, events));
        }
        Effect::Build { target } => {
            tokio::spawn(build_effect(shared, snapshot, Work::Target(target), events));
        }
        Effect::BuildLocal { test } => {
            tokio::spawn(build_effect(shared, snapshot, Work::Local { test }, events));
        }
        Effect::InspectLocal => {
            tokio::spawn(inspect_local_effect(shared, snapshot, events));
        }
        Effect::CancelBuild => {
            tokio::spawn(async move {
                if let Some(cancel) = shared.cancel.lock().await.clone() {
                    cancel.cancel();
                }
            });
        }
        Effect::Activate {
            operation_id,
            toplevel,
            at_boot,
        } => {
            tokio::spawn(activate(shared, operation_id, toplevel, at_boot, events));
        }
        Effect::RollBack {
            operation_id,
            failed_operation_id,
        } => {
            tokio::spawn(roll_back(shared, operation_id, failed_operation_id, events));
        }
        Effect::PollActivation { operation_id } => {
            tokio::spawn(poll_activation(shared, operation_id, events));
        }
        Effect::ProbeFullscreen => {
            tokio::spawn(probe_fullscreen(shared, events));
        }
        Effect::Notify { title, body } => {
            tokio::spawn(notify(shared, title, body, events));
        }
        Effect::CloseNotification => {
            tokio::spawn(async move {
                let _ = shared.notifier.close().await;
            });
        }
        Effect::OpenApp => {
            tokio::spawn(open_app(shared, ctx.ui, events));
        }
        Effect::EnsureApp => {
            tokio::spawn(ensure_app(shared, ctx.ui, events));
        }
        Effect::ClosePanel => {
            tokio::spawn(async move {
                let _ = flake_updater_desktop::close_panel(&shared.session).await;
            });
        }
        Effect::Reboot => {
            tokio::spawn(async {
                let _ = flake_updater_desktop::reboot().await;
            });
        }
        Effect::RemoveOutLink => {
            remove_out_link(&crate::store::pending_build_path(&shared.state_dir));
        }
        Effect::RestartDaemon => {
            // Handled directly by the main loop, which exits the process
            // after state has already been persisted.
        }
        Effect::ReadGenerations => {
            tokio::spawn(read_generations(shared, events));
        }
        Effect::Clean { operation_id, keep } => {
            tokio::spawn(clean(shared, operation_id, keep, events));
        }
        Effect::FindFolders => {
            tokio::task::spawn_blocking(move || {
                let names = flake_updater_setup::default_names(&shared.config);
                flake_updater_setup::find_folders(&shared.places, shared.config.kind, &names)
            })
            .then_send(events, Event::FoldersFound);
        }
        Effect::CheckFolder {
            path,
            configuration,
        } => {
            tokio::spawn(check_folder_effect(shared, path, configuration, events));
        }
        Effect::RecordHistory(entry) => {
            let path = crate::history::history_path(&shared.state_dir);
            if let Err(error) = crate::history::record(&path, *entry) {
                eprintln!("flake-updater: failed to record history: {error}");
            }
        }
    }
}

/// Also sends `Event::ProfileRead`: the profile, not only the generation
/// list, must be re-read whenever generations are, so a lasting roll back
/// offer can notice the system profile changing on its own.
async fn read_generations(shared: Arc<Shared>, events: mpsc::UnboundedSender<Event>) {
    let paths = shared.paths.clone();
    let kind = shared.config.kind;
    let (generations, profile) = tokio::task::spawn_blocking(move || {
        let generations = flake_updater_nix::generations(&paths, kind).ok();
        let profile = flake_updater_nix::profile_toplevel(&paths, kind);
        (generations, profile)
    })
    .await
    .unwrap_or((None, None));
    let _ = events.send(Event::GenerationsRead(generations));
    let _ = events.send(Event::ProfileRead(profile));
}

/// Removes the build out-link so a stale pin never outlives its build.
pub fn remove_out_link(path: &std::path::Path) {
    let _ = std::fs::remove_file(path);
}

/// The user manager's current `SSH_AUTH_SOCK`, read fresh because the
/// daemon's own environment may be older than the ssh agent.
async fn ssh_auth_sock(shared: &Arc<Shared>) -> Option<String> {
    flake_updater_desktop::desktop(&shared.session)
        .await
        .ssh_auth_sock
}

fn with_ssh_auth_sock(sock: Option<String>) -> Vec<(String, String)> {
    sock.map(|sock| vec![("SSH_AUTH_SOCK".to_string(), sock)])
        .unwrap_or_default()
}

async fn check_effect(
    shared: Arc<Shared>,
    snapshot: Snapshot,
    assume_revision: Option<String>,
    events: mpsc::UnboundedSender<Event>,
) {
    let env = with_ssh_auth_sock(ssh_auth_sock(&shared).await);
    let result =
        tokio::task::spawn_blocking(move || run_check(&shared, &snapshot, assume_revision, &env))
            .await
            .unwrap_or_else(|_| Err("the check task ended unexpectedly".to_string()));
    let _ = events.send(Event::CheckFinished(result));
}

async fn prepare_effect(
    shared: Arc<Shared>,
    snapshot: Snapshot,
    target: String,
    events: mpsc::UnboundedSender<Event>,
) {
    let env = with_ssh_auth_sock(ssh_auth_sock(&shared).await);
    let result = tokio::task::spawn_blocking(move || prepare(&shared, &snapshot, &target, &env))
        .await
        .unwrap_or_else(|_| Err("the prepare task ended unexpectedly".to_string()));
    let _ = events.send(Event::PrepareFinished(result));
}

async fn check_folder_effect(
    shared: Arc<Shared>,
    path: String,
    configuration: String,
    events: mpsc::UnboundedSender<Event>,
) {
    let env = with_ssh_auth_sock(ssh_auth_sock(&shared).await);
    let result = tokio::task::spawn_blocking(move || {
        let mut tools = shared.tools.clone();
        tools.env.extend(env);
        flake_updater_setup::inspect(
            &tools,
            &shared.state_dir,
            &shared.places,
            &shared.config,
            &path,
            &configuration,
        )
    })
    .await;
    if let Ok(value) = result {
        let _ = events.send(Event::SetupChecked(value));
    }
}

enum Work {
    Target(String),
    Local { test: bool },
}

async fn build_effect(
    shared: Arc<Shared>,
    snapshot: Snapshot,
    work: Work,
    events: mpsc::UnboundedSender<Event>,
) {
    let cancel = CancelToken::default();
    *shared.cancel.lock().await = Some(cancel.clone());
    let env = with_ssh_auth_sock(ssh_auth_sock(&shared).await);
    let result = tokio::task::spawn_blocking({
        let shared = Arc::clone(&shared);
        let events = events.clone();
        move || match work {
            Work::Target(target) => build(&shared, &snapshot, &target, &env, &cancel, &events),
            Work::Local { test } => build_local(&shared, &snapshot, test, &env, &cancel, &events),
        }
    })
    .await
    .unwrap_or_else(|_| {
        Err(BuildFailure::Failed {
            message: "the build task ended unexpectedly".to_string(),
            log: Vec::new(),
        })
    });
    let _ = events.send(Event::BuildFinished(result));
}

async fn inspect_local_effect(
    shared: Arc<Shared>,
    snapshot: Snapshot,
    events: mpsc::UnboundedSender<Event>,
) {
    let env = with_ssh_auth_sock(ssh_auth_sock(&shared).await);
    let events_for_task = events.clone();
    let result = tokio::task::spawn_blocking(move || {
        let repo = ensure_repository(&shared, &snapshot, &env)?;
        inspect_local(&repo, &events_for_task)
    })
    .await;
    match result {
        Ok(Ok(_)) => {}
        Ok(Err(message)) => {
            eprintln!("flake-updater: cannot inspect the checkout: {message}");
            let _ = events.send(Event::LocalInspected(None));
        }
        Err(_) => {
            eprintln!(
                "flake-updater: cannot inspect the checkout: the inspection task ended unexpectedly"
            );
            let _ = events.send(Event::LocalInspected(None));
        }
    }
}

/// Only the newest record for `toplevel` counts: one without a tree means the
/// same system was later installed from a commit.
fn newest_activation_tree(activations: &[ActivationRecord], toplevel: &str) -> Option<String> {
    activations
        .iter()
        .rev()
        .find(|record| record.toplevel == toplevel)
        .and_then(|record| record.tree.clone())
}

fn run_check(
    shared: &Arc<Shared>,
    snapshot: &Snapshot,
    assume_revision: Option<String>,
    env: &[(String, String)],
) -> Result<CheckReport, String> {
    let repo = ensure_repository(shared, snapshot, env)?;

    let mut running =
        flake_updater_nix::running_system(&shared.paths, shared.config.kind, &snapshot.activations)
            .map_err(|e| e.0)?;
    // `assume_revision` (a freshly booted pending revision) takes precedence
    // over a recorded tree.
    let local_tree = assume_revision
        .is_none()
        .then(|| newest_activation_tree(&snapshot.activations, &running.toplevel))
        .flatten();
    if let Some(revision) = assume_revision {
        running.revision = Some(revision);
    }

    repo.refresh().map_err(|e| e.0)?;

    if let Some(tree) = &local_tree {
        return repo.check_tree(running, tree).map_err(|e| e.0);
    }

    let mut report = repo.check(running.clone()).map_err(|e| e.0)?;

    let unresolved = matches!(
        report.relation,
        flake_updater_contracts::status::Relation::UnknownRevision
            | flake_updater_contracts::status::Relation::UnknownCommit
    ) || running.dirty;
    if unresolved {
        let built_at = flake_updater_nix::built_at(&shared.paths, shared.config.kind);
        let selection = snapshot
            .selection
            .clone()
            .ok_or_else(|| "no selection".to_string())?;
        let mut tools = shared.tools.clone();
        tools.env.extend(env.iter().cloned());
        let (identified, searched) = flake_updater_setup::identify(
            &tools,
            &repo,
            &selection,
            shared.config.kind,
            &running.toplevel,
            built_at,
            snapshot.searched.as_ref(),
        );
        let identified_record = identified.clone().map(|revision| ActivationRecord {
            toplevel: running.toplevel.clone(),
            revision,
            tree: None,
        });
        if let Some(revision) = identified {
            running.revision = Some(revision);
            report = repo.check(running).map_err(|e| e.0)?;
        }
        report = with_identification(report, identified_record, searched);
    }
    Ok(report)
}

/// The second `check()` after a successful search builds a brand new
/// `CheckReport`, which would otherwise lose the proven commit and the
/// search record; both are reapplied no matter which `report` survives.
fn with_identification(
    mut report: CheckReport,
    identified: Option<ActivationRecord>,
    searched: Search,
) -> CheckReport {
    if identified.is_some() {
        report.identified = identified;
    }
    report.searched = Some(searched);
    report
}

fn prepare(
    shared: &Arc<Shared>,
    snapshot: &Snapshot,
    target: &str,
    env: &[(String, String)],
) -> Result<Option<flake_updater_contracts::status::Blocker>, String> {
    let repo = ensure_repository(shared, snapshot, env)?;
    repo.fast_forward(target).map_err(|e| e.0)
}

fn build(
    shared: &Arc<Shared>,
    snapshot: &Snapshot,
    target: &str,
    env: &[(String, String)],
    cancel: &CancelToken,
    events: &mpsc::UnboundedSender<Event>,
) -> Result<flake_updater_contracts::state::BuildOutcome, BuildFailure> {
    let repo =
        ensure_repository(shared, snapshot, env).map_err(|message| BuildFailure::Failed {
            message,
            log: Vec::new(),
        })?;
    let flake_url = repo.flake_url(target);
    let installable = flake_updater_nix::installable(
        &flake_url,
        shared.config.kind,
        selection_configuration(snapshot),
    );
    let out_link = crate::store::pending_build_path(&shared.state_dir);
    let previous_toplevel = snapshot
        .operation
        .as_ref()
        .and_then(|operation| operation.previous_toplevel.clone())
        .unwrap_or_default();
    let mut tools = shared.tools.clone();
    tools.env.extend(env.iter().cloned());
    let events = events.clone();
    let mut on_progress = move |progress| {
        let _ = events.send(Event::BuildProgress(progress));
    };
    flake_updater_nix::build(
        &tools,
        &installable,
        &out_link,
        &previous_toplevel,
        cancel,
        &mut on_progress,
    )
}

/// Fits the two steps of a test into one bar that never goes back.
fn test_progress(building: bool, progress: Progress) -> Progress {
    if building {
        Progress {
            percent: 50 + progress.percent / 2,
            text: progress.text,
        }
    } else {
        Progress {
            percent: progress.percent / 2,
            text: format!("Flake check: {}", progress.text),
        }
    }
}

fn inspect_local(
    repo: &Repository,
    events: &mpsc::UnboundedSender<Event>,
) -> Result<Option<flake_updater_contracts::state::LocalChanges>, String> {
    let changes = repo.local_changes().map_err(|e| e.0)?;
    let _ = events.send(Event::LocalInspected(changes.clone()));
    Ok(changes)
}

fn build_local(
    shared: &Arc<Shared>,
    snapshot: &Snapshot,
    test: bool,
    env: &[(String, String)],
    cancel: &CancelToken,
    events: &mpsc::UnboundedSender<Event>,
) -> Result<BuildOutcome, BuildFailure> {
    let repo =
        ensure_repository(shared, snapshot, env).map_err(|message| BuildFailure::Failed {
            message,
            log: Vec::new(),
        })?;

    let first = inspect_local(&repo, events)
        .map_err(|message| BuildFailure::Failed {
            message,
            log: Vec::new(),
        })?
        .ok_or_else(|| BuildFailure::Failed {
            message: "The checkout has no local changes.".to_string(),
            log: Vec::new(),
        })?;

    let flake_url = repo.local_flake_url();

    if test {
        let mut tools = shared.tools.clone();
        tools.env.extend(env.iter().cloned());
        let events = events.clone();
        let mut on_progress = move |progress| {
            let _ = events.send(Event::BuildProgress(test_progress(false, progress)));
        };
        flake_updater_nix::check(&tools, &flake_url, cancel, &mut on_progress)?;
    }

    // Read fresh, not `operation.previous_toplevel`: that can be hours old.
    let running = flake_updater_nix::running_system(&shared.paths, shared.config.kind, &[])
        .map_err(|error| BuildFailure::Failed {
            message: error.0,
            log: Vec::new(),
        })?;

    let installable = flake_updater_nix::installable(
        &flake_url,
        shared.config.kind,
        selection_configuration(snapshot),
    );
    let out_link = crate::store::pending_build_path(&shared.state_dir);
    let mut tools = shared.tools.clone();
    tools.env.extend(env.iter().cloned());
    let progress_events = events.clone();
    let mut on_progress = move |progress| {
        let mapped = if test {
            test_progress(true, progress)
        } else {
            progress
        };
        let _ = progress_events.send(Event::BuildProgress(mapped));
    };
    let outcome = flake_updater_nix::build(
        &tools,
        &installable,
        &out_link,
        &running.toplevel,
        cancel,
        &mut on_progress,
    )?;

    let built_tree = match inspect_local(&repo, events) {
        Ok(Some(second)) => Ok(Some(second.tree)),
        // Committed and pushed during the build, or discarded.
        Ok(None) => repo.head_tree().map_err(|e| e.0),
        Err(message) => Err(message),
    }
    .map_err(|message| BuildFailure::Failed {
        message,
        log: Vec::new(),
    })?;
    let tree = built_tree.filter(|tree| *tree == first.tree);

    Ok(BuildOutcome {
        toplevel: outcome.toplevel,
        previous_toplevel: outcome.previous_toplevel,
        downloaded_bytes: outcome.downloaded_bytes,
        closure: outcome.closure,
        local: Some(LocalSource {
            revision: first.head,
            tree,
        }),
    })
}

fn selection_configuration(snapshot: &Snapshot) -> &str {
    snapshot
        .selection
        .as_ref()
        .map(|selection| selection.configuration.as_str())
        .unwrap_or_default()
}

fn ensure_repository(
    shared: &Arc<Shared>,
    snapshot: &Snapshot,
    env: &[(String, String)],
) -> Result<Repository, String> {
    let selection = snapshot
        .selection
        .clone()
        .ok_or_else(|| "no selection".to_string())?;
    Ok(Repository::new(&shared.state_dir, &selection, env))
}

async fn activate(
    shared: Arc<Shared>,
    operation_id: String,
    toplevel: String,
    at_boot: bool,
    events: mpsc::UnboundedSender<Event>,
) {
    let result = if at_boot {
        shared
            .activator
            .activate_at_boot(&operation_id, &toplevel)
            .await
    } else {
        shared.activator.activate(&operation_id, &toplevel).await
    };
    match result {
        Ok(()) => {
            let _ = events.send(Event::ActivationStarted);
            run_poll(shared, operation_id, events, true).await;
        }
        Err(error) => send_refusal(&events, error),
    }
}

async fn roll_back(
    shared: Arc<Shared>,
    operation_id: String,
    failed_operation_id: String,
    events: mpsc::UnboundedSender<Event>,
) {
    match shared
        .activator
        .roll_back(&operation_id, &failed_operation_id)
        .await
    {
        Ok(()) => {
            let _ = events.send(Event::ActivationStarted);
            run_poll(shared, operation_id, events, true).await;
        }
        Err(error) => send_refusal(&events, error),
    }
}

async fn clean(
    shared: Arc<Shared>,
    operation_id: String,
    keep: u32,
    events: mpsc::UnboundedSender<Event>,
) {
    match shared.activator.clean(&operation_id, keep).await {
        Ok(true) => {
            // As for an activation: without this, awaiting_password is never
            // cleared and the panel's cleaning card stays hidden.
            let _ = events.send(Event::ActivationStarted);
            run_poll(shared, operation_id, events, true).await;
        }
        Ok(false) => {
            let _ = events.send(Event::CleanupNotNeeded);
        }
        Err(error) => send_refusal(&events, error),
    }
}

async fn poll_activation(
    shared: Arc<Shared>,
    operation_id: String,
    events: mpsc::UnboundedSender<Event>,
) {
    // A recovery poll after the daemon restarted: the runner had every
    // chance to write a report already, so a missing one is final at once.
    run_poll(shared, operation_id, events, false).await;
}

fn send_refusal(events: &mpsc::UnboundedSender<Event>, error: ActivationError) {
    match error {
        ActivationError::NoRollBack(message) => {
            let _ = events.send(Event::RollBackUnavailable { message });
        }
        other => {
            let no_agent = matches!(other, ActivationError::NoAgent(_));
            let _ = events.send(Event::ActivationRefused {
                message: other.to_string(),
                no_agent,
            });
        }
    }
}

/// How long a missing report is tolerated right after a fresh start, before
/// the runner unit has had a chance to write its first one.
const MISSING_REPORT_GRACE: Duration = Duration::from_secs(10);

/// Whether a missing report (`Activator::report` returning `Ok(None)`)
/// should be retried a little longer rather than treated as final:
/// only right after dispatching the activation ourselves (`fresh_start`),
/// never while recovering a poll after a daemon restart, and only before
/// any report has ever been seen for this operation.
fn tolerate_missing_report(fresh_start: bool, seen_report: bool, elapsed: Duration) -> bool {
    fresh_start && !seen_report && elapsed < MISSING_REPORT_GRACE
}

/// `fresh_start` is `true` right after this daemon dispatched the
/// activation/roll-back/clean-up itself, `false` when recovering a poll for
/// one dispatched before a daemon restart (`Effect::PollActivation`).
async fn run_poll(
    shared: Arc<Shared>,
    operation_id: String,
    events: mpsc::UnboundedSender<Event>,
    fresh_start: bool,
) {
    let started = Instant::now();
    let mut seen_report = false;
    let mut last_message: Option<String> = None;
    loop {
        match shared.activator.report(&operation_id).await {
            Ok(Some(report)) if report.state == ActivationState::Finished => {
                report_finished(&shared, Some(report), &events).await;
                return;
            }
            Ok(Some(report)) => {
                seen_report = true;
                if report.kind == ActivationKind::Clean
                    && let Some(message) = report.message.clone()
                    && last_message.as_deref() != Some(message.as_str())
                {
                    last_message = Some(message.clone());
                    let _ = events.send(Event::CleanupProgress(message));
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            Ok(None) => {
                if tolerate_missing_report(fresh_start, seen_report, started.elapsed()) {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    continue;
                }
                report_finished(&shared, None, &events).await;
                return;
            }
            Err(_) => {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    }
}

async fn report_finished(
    shared: &Arc<Shared>,
    report: Option<flake_updater_contracts::activation::ActivationReport>,
    events: &mpsc::UnboundedSender<Event>,
) {
    let paths = shared.paths.clone();
    let kind = shared.config.kind;
    let current_toplevel = tokio::task::spawn_blocking(move || {
        flake_updater_nix::running_system(&paths, kind, &[])
            .map(|running| running.toplevel)
            .unwrap_or_default()
    })
    .await
    .unwrap_or_default();
    let restart_required = if kind == TargetKind::Nixos {
        let paths = shared.paths.clone();
        tokio::task::spawn_blocking(move || flake_updater_nix::restart_required(&paths))
            .await
            .unwrap_or(false)
    } else {
        false
    };
    let _ = events.send(Event::ActivationReported {
        report,
        current_toplevel,
        restart_required,
    });
}

async fn probe_fullscreen(shared: Arc<Shared>, events: mpsc::UnboundedSender<Event>) {
    let desktop = flake_updater_desktop::desktop(&shared.session).await;
    let state = flake_updater_desktop::fullscreen(&desktop).await;
    let _ = events.send(Event::Fullscreen(state));
}

/// `true` and tells the engine so (`Event::Fullscreen(NoDesktop)`) when the
/// daemon started before any desktop, since `OpenApp`/`EnsureApp` have
/// nothing to open or restart yet. Checked again here rather than trusted
/// from `ctx`, because the desktop may have appeared since `ctx` was built.
async fn no_desktop_yet(shared: &Arc<Shared>, events: &mpsc::UnboundedSender<Event>) -> bool {
    let desktop = flake_updater_desktop::desktop(&shared.session).await;
    if desktop.kind == DesktopKind::None {
        let _ = events.send(Event::Fullscreen(Fullscreen::NoDesktop));
        true
    } else {
        false
    }
}

async fn open_app(shared: Arc<Shared>, ui: Ui, events: mpsc::UnboundedSender<Event>) {
    if no_desktop_yet(&shared, &events).await {
        return;
    }
    let token = shared.last_notification_token.lock().await.take();
    let _ = match ui {
        Ui::Panel => flake_updater_desktop::open_panel(&shared.session).await,
        _ => flake_updater_desktop::open_app(&shared.session, token.as_deref()).await,
    };
}

async fn ensure_app(shared: Arc<Shared>, ui: Ui, events: mpsc::UnboundedSender<Event>) {
    if no_desktop_yet(&shared, &events).await {
        return;
    }
    let _ = match ui {
        Ui::Panel => flake_updater_desktop::restart_panel(&shared.session).await,
        _ => flake_updater_desktop::ensure_app(&shared.session).await,
    };
}

async fn notify(
    shared: Arc<Shared>,
    title: String,
    body: String,
    events: mpsc::UnboundedSender<Event>,
) {
    if shared.notifier.show(&title, &body).await.is_ok() {
        *shared.pending_notification.lock().await = None;
        tokio::spawn(wait_for_click(shared, events));
    } else {
        *shared.pending_notification.lock().await = Some((title, body));
    }
}

/// Retries a `Notify` that failed because the notification service was not
/// on the bus yet. Called on ticks while the popup is held, so a login-time
/// notification is not lost.
pub async fn retry_pending_notification(shared: Arc<Shared>, events: mpsc::UnboundedSender<Event>) {
    let pending = shared.pending_notification.lock().await.clone();
    if let Some((title, body)) = pending
        && shared.notifier.show(&title, &body).await.is_ok()
    {
        *shared.pending_notification.lock().await = None;
        tokio::spawn(wait_for_click(shared, events));
    }
}

/// Without this, a click on GNOME or COSMIC (where the popup only ever
/// shows as a notification, never fullscreen-probed into a panel) does
/// nothing: nothing ever told the engine the notification was clicked, so
/// the popup never opened. `clicked()` resolves to `None` when the
/// notification was merely dismissed or replaced, not clicked.
async fn wait_for_click(shared: Arc<Shared>, events: mpsc::UnboundedSender<Event>) {
    if let Some(token) = shared.notifier.clicked().await {
        *shared.last_notification_token.lock().await = Some(token);
        let _ = events.send(Event::NotificationClicked);
    }
}

trait ThenSend<T> {
    fn then_send(
        self,
        events: mpsc::UnboundedSender<Event>,
        map: impl FnOnce(T) -> Event + Send + 'static,
    );
}

impl<T: Send + 'static> ThenSend<T> for tokio::task::JoinHandle<T> {
    fn then_send(
        self,
        events: mpsc::UnboundedSender<Event>,
        map: impl FnOnce(T) -> Event + Send + 'static,
    ) {
        tokio::spawn(async move {
            if let Ok(value) = self.await {
                let _ = events.send(map(value));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SCRATCH_COUNTER: AtomicU64 = AtomicU64::new(0);

    /// Skips only when there is no bus to even try (a local sandbox); the
    /// VM check runs under `dbus-run-session`, which sets
    /// `DBUS_SESSION_BUS_ADDRESS`, so once it is set a session that still
    /// does not answer is a real test failure, not something to skip past.
    async fn session_for_test() -> Option<zbus::Connection> {
        std::env::var_os("DBUS_SESSION_BUS_ADDRESS")?;
        Some(
            zbus::Connection::session()
                .await
                .expect("DBUS_SESSION_BUS_ADDRESS is set but the session bus did not answer"),
        )
    }

    /// A `Shared` for a daemon with nothing configured, backed by `session`.
    /// Every test using it needs a real session bus, since `Notifier` and
    /// `desktop()` both talk to one; tests skip themselves when none exists.
    async fn test_shared(session: zbus::Connection) -> Arc<Shared> {
        let n = SCRATCH_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "flake-updater-runner-test-{}-{n}",
            std::process::id()
        ));
        shared_with_tools(session, &dir, NixTools::default()).await
    }

    async fn shared_with_tools(
        session: zbus::Connection,
        dir: &Path,
        tools: NixTools,
    ) -> Arc<Shared> {
        Arc::new(Shared {
            tools,
            paths: SystemPaths {
                current_system: dir.join("current-system"),
                ..SystemPaths::detect(dir)
            },
            places: Places {
                home: dir.to_path_buf(),
                etc_nixos: dir.join("etc-nixos"),
            },
            activator: Activator::System,
            config: Config::from_json(r#"{"kind":"nixos"}"#).unwrap(),
            state_dir: dir.to_path_buf(),
            session: session.clone(),
            notifier: Arc::new(Notifier::new(&session).await.unwrap()),
            cancel: Mutex::new(None),
            last_notification_token: Mutex::new(None),
            pending_notification: Mutex::new(None),
        })
    }

    /// `true` when this sandbox has no desktop either, matching the daemon's
    /// own situation right after `default.target`: nothing in `Desktop`
    /// indicates Hyprland or anything else.
    async fn sandbox_has_no_desktop(session: &zbus::Connection) -> bool {
        flake_updater_desktop::desktop(session).await.kind == DesktopKind::None
    }

    async fn shared_with_paths_and_kind(
        session: zbus::Connection,
        dir: &Path,
        paths: SystemPaths,
        kind: TargetKind,
    ) -> Arc<Shared> {
        let config_json = match kind {
            TargetKind::Nixos => r#"{"kind":"nixos"}"#,
            TargetKind::HomeManager => r#"{"kind":"home-manager"}"#,
        };
        Arc::new(Shared {
            tools: NixTools::default(),
            paths,
            places: Places {
                home: dir.to_path_buf(),
                etc_nixos: dir.join("etc-nixos"),
            },
            activator: Activator::System,
            config: Config::from_json(config_json).unwrap(),
            state_dir: dir.to_path_buf(),
            session: session.clone(),
            notifier: Arc::new(Notifier::new(&session).await.unwrap()),
            cancel: Mutex::new(None),
            last_notification_token: Mutex::new(None),
            pending_notification: Mutex::new(None),
        })
    }

    /// `current_system` and `booted_system` with a different kernel symlink
    /// each, so `restart_required` reports `true`.
    fn mismatched_kernel_paths(dir: &Path) -> SystemPaths {
        let current = dir.join("current-system");
        let booted = dir.join("booted-system");
        std::fs::create_dir_all(&current).unwrap();
        std::fs::create_dir_all(&booted).unwrap();
        let kernel_a = dir.join("kernel-a");
        let kernel_b = dir.join("kernel-b");
        std::fs::write(&kernel_a, b"a").unwrap();
        std::fs::write(&kernel_b, b"b").unwrap();
        for component in ["kernel", "initrd", "kernel-modules"] {
            std::os::unix::fs::symlink(&kernel_a, booted.join(component)).unwrap();
            std::os::unix::fs::symlink(&kernel_b, current.join(component)).unwrap();
        }
        SystemPaths {
            current_system: current,
            booted_system: booted,
            ..SystemPaths::detect(dir)
        }
    }

    #[tokio::test]
    async fn report_finished_reports_a_restart_only_for_nixos() {
        let Some(session) = session_for_test().await else {
            return;
        };
        let n = SCRATCH_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "flake-updater-runner-restart-test-{}-{n}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = mismatched_kernel_paths(&dir);

        let nixos =
            shared_with_paths_and_kind(session.clone(), &dir, paths.clone(), TargetKind::Nixos)
                .await;
        let (events_tx, mut events_rx) = mpsc::unbounded_channel();
        report_finished(&nixos, None, &events_tx).await;
        let Event::ActivationReported {
            restart_required, ..
        } = events_rx.try_recv().unwrap()
        else {
            panic!("expected ActivationReported");
        };
        assert!(
            restart_required,
            "a differing kernel on NixOS must report a restart"
        );

        let home = shared_with_paths_and_kind(session, &dir, paths, TargetKind::HomeManager).await;
        let (events_tx, mut events_rx) = mpsc::unbounded_channel();
        report_finished(&home, None, &events_tx).await;
        let Event::ActivationReported {
            restart_required, ..
        } = events_rx.try_recv().unwrap()
        else {
            panic!("expected ActivationReported");
        };
        assert!(
            !restart_required,
            "Home Manager must never report a restart"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn send_refusal_maps_no_roll_back_to_roll_back_unavailable() {
        let (events_tx, mut events_rx) = mpsc::unbounded_channel();

        send_refusal(&events_tx, ActivationError::NoRollBack("gone".to_string()));

        assert_eq!(
            events_rx.try_recv(),
            Ok(Event::RollBackUnavailable {
                message: "gone".to_string()
            })
        );
    }

    #[test]
    fn send_refusal_keeps_other_errors_as_activation_refused() {
        let (events_tx, mut events_rx) = mpsc::unbounded_channel();

        send_refusal(&events_tx, ActivationError::Refused("no".to_string()));

        assert_eq!(
            events_rx.try_recv(),
            Ok(Event::ActivationRefused {
                message: "no".to_string(),
                no_agent: false
            })
        );
    }

    fn sample_history_entry() -> flake_updater_contracts::history::HistoryEntry {
        flake_updater_contracts::history::HistoryEntry {
            id: "0123456789abcdef0123456789abcdef".to_string(),
            time: 1_700_000_000,
            kind: flake_updater_contracts::history::HistoryKind::Update,
            result: flake_updater_contracts::history::HistoryResult::Installed,
            summary: flake_updater_contracts::status::Summary {
                old_revision: Some("abc1234".to_string()),
                new_revision: "def5678".to_string(),
                commits: Vec::new(),
                commits_total: 0,
                closure: None,
                downloaded_bytes: 0,
                failed_units: Vec::new(),
                cleanup: None,
            },
            error: None,
        }
    }

    fn empty_context() -> Context {
        Context {
            now: 0,
            tomorrow: 0,
            boot_id: "boot-1".to_string(),
            fresh_id: "fresh-1".to_string(),
            interval_seconds: 60,
            ui: Ui::Gtk,
            kind: flake_updater_contracts::config::TargetKind::Nixos,
            preset: false,
            review: false,
            selection_valid: false,
        }
    }

    /// `RecordHistory` must run synchronously in `dispatch`, so the file
    /// already has the entry the moment `dispatch` returns, with no
    /// `.await` needed in between.
    #[tokio::test]
    async fn record_history_has_written_the_file_once_dispatch_returns() {
        let Some(session) = session_for_test().await else {
            return;
        };
        let n = SCRATCH_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "flake-updater-runner-history-test-{}-{n}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let shared = shared_with_tools(session, &dir, NixTools::default()).await;
        let (events_tx, _events_rx) = mpsc::unbounded_channel();
        let entry = sample_history_entry();

        dispatch(
            Effect::RecordHistory(Box::new(entry.clone())),
            Arc::clone(&shared),
            Snapshot::default(),
            empty_context(),
            events_tx,
        );

        let path = crate::history::history_path(&dir);
        let saved = crate::history::load(&path).entries;
        assert_eq!(saved, vec![entry]);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn open_app_without_a_desktop_sends_no_desktop_and_starts_nothing() {
        let Some(session) = session_for_test().await else {
            return;
        };
        if !sandbox_has_no_desktop(&session).await {
            return;
        }
        let shared = test_shared(session).await;
        let (events_tx, mut events_rx) = mpsc::unbounded_channel();

        open_app(Arc::clone(&shared), Ui::Gtk, events_tx).await;

        assert_eq!(
            events_rx.try_recv(),
            Ok(Event::Fullscreen(Fullscreen::NoDesktop))
        );
        assert!(
            events_rx.try_recv().is_err(),
            "nothing else should run without a desktop"
        );
    }

    #[tokio::test]
    async fn ensure_app_without_a_desktop_sends_no_desktop_and_starts_nothing() {
        let Some(session) = session_for_test().await else {
            return;
        };
        if !sandbox_has_no_desktop(&session).await {
            return;
        }
        let shared = test_shared(session).await;
        let (events_tx, mut events_rx) = mpsc::unbounded_channel();

        ensure_app(Arc::clone(&shared), Ui::Panel, events_tx).await;

        assert_eq!(
            events_rx.try_recv(),
            Ok(Event::Fullscreen(Fullscreen::NoDesktop))
        );
        assert!(
            events_rx.try_recv().is_err(),
            "nothing else should run without a desktop"
        );
    }

    /// A notification that fails because the service is not on the bus yet
    /// must stay pending (never dropped), and must go out once a service
    /// claims `org.freedesktop.Notifications`, as on a later tick.
    #[tokio::test]
    async fn a_failed_notification_is_retried_once_a_service_appears() {
        let Some(session) = session_for_test().await else {
            return;
        };
        let shared = test_shared(session.clone()).await;
        let (events_tx, _events_rx) = mpsc::unbounded_channel();

        notify(
            Arc::clone(&shared),
            "title".to_string(),
            "body".to_string(),
            events_tx.clone(),
        )
        .await;
        let after_first_attempt = shared.pending_notification.lock().await.clone();
        let Some(pending) = after_first_attempt else {
            // A real notification service is already running in this
            // sandbox; nothing to retry, so there is nothing left to prove.
            return;
        };
        assert_eq!(pending, ("title".to_string(), "body".to_string()));

        retry_pending_notification(Arc::clone(&shared), events_tx.clone()).await;
        assert_eq!(
            *shared.pending_notification.lock().await,
            Some(("title".to_string(), "body".to_string())),
            "still pending without a notification service"
        );

        let Some(server) = session_for_test().await else {
            return;
        };
        server
            .object_server()
            .at("/org/freedesktop/Notifications", FakeNotifications)
            .await
            .unwrap();
        let Ok(()) = server.request_name("org.freedesktop.Notifications").await else {
            // Something else already owns the name; cannot force the retry
            // to succeed here, so stop without asserting further.
            return;
        };

        retry_pending_notification(Arc::clone(&shared), events_tx).await;
        assert_eq!(*shared.pending_notification.lock().await, None);
    }

    /// Without `wait_for_click`, a click on GNOME or COSMIC (where the
    /// popup is only ever a notification, never a fullscreen-probed panel)
    /// does nothing, because nothing ever told the engine. A click must
    /// send `NotificationClicked` and leave a token for `open_app`.
    #[tokio::test]
    async fn a_click_sends_notification_clicked_with_a_token() {
        let Some(session) = session_for_test().await else {
            return;
        };
        let shared = test_shared(session).await;

        let Some(server) = session_for_test().await else {
            return;
        };
        server
            .object_server()
            .at("/org/freedesktop/Notifications", FakeNotifications)
            .await
            .unwrap();
        let Ok(()) = server.request_name("org.freedesktop.Notifications").await else {
            // Something else already owns the name in this test run;
            // cannot force a click through a service we do not control.
            return;
        };

        let (events_tx, mut events_rx) = mpsc::unbounded_channel();
        notify(
            Arc::clone(&shared),
            "title".to_string(),
            "body".to_string(),
            events_tx,
        )
        .await;

        server
            .emit_signal(
                None::<&str>,
                "/org/freedesktop/Notifications",
                "org.freedesktop.Notifications",
                "ActionInvoked",
                &(1u32, "default"),
            )
            .await
            .unwrap();

        let event = tokio::time::timeout(Duration::from_secs(5), events_rx.recv())
            .await
            .expect("a click must send NotificationClicked in time")
            .expect("the events channel must not have closed");
        assert_eq!(event, Event::NotificationClicked);
        assert_eq!(
            shared.last_notification_token.lock().await.as_deref(),
            Some(String::new()).as_deref()
        );
    }

    #[test]
    fn tolerate_missing_report_only_within_the_grace_window_of_a_fresh_start() {
        assert!(tolerate_missing_report(true, false, Duration::from_secs(0)));
        assert!(tolerate_missing_report(
            true,
            false,
            MISSING_REPORT_GRACE - Duration::from_secs(1)
        ));
        assert!(!tolerate_missing_report(true, false, MISSING_REPORT_GRACE));
    }

    #[test]
    fn tolerate_missing_report_is_final_at_once_when_recovering() {
        assert!(!tolerate_missing_report(
            false,
            false,
            Duration::from_secs(0)
        ));
    }

    #[test]
    fn tolerate_missing_report_is_final_once_a_report_has_been_seen() {
        assert!(!tolerate_missing_report(true, true, Duration::from_secs(1)));
    }

    #[test]
    fn with_identification_survives_a_second_check_report() {
        let running = flake_updater_contracts::status::RunningSystem {
            toplevel: "/nix/store/abc-system".to_string(),
            revision: None,
            dirty: false,
        };
        let second_check = CheckReport {
            running,
            relation: flake_updater_contracts::status::Relation::Behind,
            target: None,
            blocker: None,
            identified: None,
            searched: None,
        };
        let identified = Some(ActivationRecord {
            toplevel: "/nix/store/abc-system".to_string(),
            revision: "deadbeef".to_string(),
            tree: None,
        });
        let searched = Search {
            toplevel: "/nix/store/abc-system".to_string(),
            newest: "deadbeef".to_string(),
        };

        let merged = with_identification(second_check, identified.clone(), searched.clone());

        assert_eq!(merged.identified, identified);
        assert_eq!(merged.searched, Some(searched));
    }

    #[test]
    fn with_identification_keeps_searched_without_a_proven_commit() {
        let running = flake_updater_contracts::status::RunningSystem {
            toplevel: "/nix/store/abc-system".to_string(),
            revision: None,
            dirty: false,
        };
        let report = CheckReport {
            running,
            relation: flake_updater_contracts::status::Relation::UnknownRevision,
            target: None,
            blocker: None,
            identified: None,
            searched: None,
        };
        let searched = Search {
            toplevel: "/nix/store/abc-system".to_string(),
            newest: "deadbeef".to_string(),
        };

        let merged = with_identification(report, None, searched.clone());

        assert_eq!(merged.identified, None);
        assert_eq!(merged.searched, Some(searched));
    }

    fn fake_nix(dir: &Path, body: &str) -> NixTools {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("nix");
        std::fs::write(&path, body).unwrap();
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();
        NixTools {
            nix: path,
            env: Vec::new(),
        }
    }

    fn git_local(dir: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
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

    fn local_checkout(dir: &Path) -> PathBuf {
        let checkout = dir.join("checkout");
        std::fs::create_dir_all(&checkout).unwrap();
        git_local(&checkout, &["init", "--quiet", "-b", "main"]);
        std::fs::write(checkout.join("flake.nix"), "{ outputs = _: {}; }\n").unwrap();
        git_local(&checkout, &["add", "."]);
        git_local(&checkout, &["commit", "--quiet", "-m", "init"]);
        std::fs::write(
            checkout.join("flake.nix"),
            "{ outputs = _: {}; } # local edit\n",
        )
        .unwrap();
        checkout
    }

    fn local_selection(checkout: &Path) -> Selection {
        Selection {
            checkout: Some(checkout.to_path_buf()),
            remote: None,
            branch: "main".to_string(),
            flake_dir: None,
            configuration: "my-host".to_string(),
            preset: false,
        }
    }

    fn local_build_scratch_dir() -> PathBuf {
        let n = SCRATCH_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "flake-updater-runner-local-test-{}-{n}",
            std::process::id()
        ));
        std::fs::create_dir_all(dir.join("current-system")).unwrap();
        dir
    }

    #[test]
    fn test_progress_never_goes_back_between_the_steps() {
        let last_check = test_progress(
            false,
            Progress {
                percent: 100,
                text: "done".to_string(),
            },
        );
        let first_build = test_progress(
            true,
            Progress {
                percent: 0,
                text: "start".to_string(),
            },
        );
        assert!(
            first_build.percent >= last_check.percent,
            "check ended at {}, build started at {}",
            last_check.percent,
            first_build.percent
        );
    }

    #[tokio::test]
    async fn a_failing_flake_check_stops_before_the_build() {
        let Some(session) = session_for_test().await else {
            return;
        };
        let dir = local_build_scratch_dir();
        let checkout = local_checkout(&dir);

        let marker = dir.join("build-called");
        let script = format!(
            "#!/bin/sh\ncase \"$*\" in\n  *\"flake check\"*) echo 'error: fake failure' >&2; exit 1 ;;\n  *build*) touch {} ; echo /nix/store/zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz-example-system ; exit 0 ;;\n  *) exit 1 ;;\nesac\n",
            marker.display()
        );
        let shared = shared_with_tools(session, &dir, fake_nix(&dir, &script)).await;
        let snapshot = Snapshot {
            selection: Some(local_selection(&checkout)),
            ..Snapshot::default()
        };
        let (events_tx, mut events_rx) = mpsc::unbounded_channel();
        let cancel = CancelToken::default();

        let result = build_local(&shared, &snapshot, true, &[], &cancel, &events_tx);

        assert!(
            matches!(result, Err(BuildFailure::Failed { .. })),
            "{result:?}"
        );
        assert!(
            !marker.exists(),
            "the build must not run after a failing check"
        );
        let mut saw_inspected = false;
        while let Ok(event) = events_rx.try_recv() {
            if matches!(event, Event::LocalInspected(Some(_))) {
                saw_inspected = true;
            }
        }
        assert!(
            saw_inspected,
            "build_local must report the first inspection"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn a_passing_test_checks_then_builds_the_working_tree() {
        let Some(session) = session_for_test().await else {
            return;
        };
        let dir = local_build_scratch_dir();
        let checkout = local_checkout(&dir);

        let script = "#!/bin/sh\ncase \"$*\" in\n  *\"flake check\"*) exit 0 ;;\n  *build*) echo /nix/store/zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz-example-system ; exit 0 ;;\n  *) exit 1 ;;\nesac\n";
        let shared = shared_with_tools(session, &dir, fake_nix(&dir, script)).await;
        let snapshot = Snapshot {
            selection: Some(local_selection(&checkout)),
            ..Snapshot::default()
        };
        let (events_tx, mut events_rx) = mpsc::unbounded_channel();
        let cancel = CancelToken::default();

        let result = build_local(&shared, &snapshot, true, &[], &cancel, &events_tx);

        let outcome = result.unwrap_or_else(|error| panic!("{error:?}"));
        assert_eq!(
            outcome.toplevel,
            "/nix/store/zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz-example-system"
        );
        let local = outcome
            .local
            .expect("a local build must report a LocalSource");
        assert!(
            local.tree.is_some(),
            "an unchanged tree must survive the build"
        );

        let mut inspections = 0;
        while let Ok(event) = events_rx.try_recv() {
            if matches!(event, Event::LocalInspected(_)) {
                inspections += 1;
            }
        }
        assert_eq!(
            inspections, 2,
            "build_local must inspect before and after the build"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Builds local changes on top of a pushed commit, with a fake `nix` whose
    /// build step runs `during_build` in the checkout. Also returns what each
    /// inspection reported.
    async fn local_build_while(
        session: zbus::Connection,
        during_build: &str,
    ) -> (
        Result<BuildOutcome, BuildFailure>,
        Vec<Option<flake_updater_contracts::state::LocalChanges>>,
    ) {
        let dir = local_build_scratch_dir();
        let checkout = local_checkout(&dir);
        git_local(&dir, &["init", "--bare", "--quiet", "remote.git"]);
        let remote = dir.join("remote.git");
        git_local(
            &checkout,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        git_local(&checkout, &["push", "--quiet", "-u", "origin", "main"]);

        let script = format!(
            "#!/bin/sh\ncase \"$*\" in\n  *\" build \"*) cd {} && {during_build} && echo /nix/store/zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz-example-system ;;\n  *) exit 1 ;;\nesac\n",
            checkout.display()
        );
        let shared = shared_with_tools(session, &dir, fake_nix(&dir, &script)).await;
        let snapshot = Snapshot {
            selection: Some(local_selection(&checkout)),
            ..Snapshot::default()
        };
        let (events_tx, mut events_rx) = mpsc::unbounded_channel();
        let cancel = CancelToken::default();

        let result = build_local(&shared, &snapshot, false, &[], &cancel, &events_tx);

        let mut inspections = Vec::new();
        while let Ok(event) = events_rx.try_recv() {
            if let Event::LocalInspected(changes) = event {
                inspections.push(changes);
            }
        }
        std::fs::remove_dir_all(&dir).ok();
        (result, inspections)
    }

    #[tokio::test]
    async fn a_commit_and_push_during_the_build_keeps_the_tree() {
        let Some(session) = session_for_test().await else {
            return;
        };
        let (result, inspections) = local_build_while(
            session,
            "git -c user.name=Test -c user.email=test@example.invalid commit --quiet -am edit && git push --quiet",
        )
        .await;

        let [Some(first), None] = inspections.as_slice() else {
            panic!("the push must leave no local changes: {inspections:?}");
        };
        let local = result.unwrap().local.unwrap();
        assert_eq!(local.tree.as_ref(), Some(&first.tree));
    }

    #[tokio::test]
    async fn discarding_the_edit_during_the_build_drops_the_tree() {
        let Some(session) = session_for_test().await else {
            return;
        };
        let (result, inspections) =
            local_build_while(session, "git checkout --quiet -- flake.nix").await;

        assert!(
            matches!(inspections.as_slice(), [Some(_), None]),
            "{inspections:?}"
        );
        assert_eq!(result.unwrap().local.unwrap().tree, None);
    }

    #[tokio::test]
    async fn a_failing_second_inspection_fails_the_build() {
        let Some(session) = session_for_test().await else {
            return;
        };
        let (result, inspections) = local_build_while(session, "rm .git/HEAD").await;

        assert_eq!(inspections.len(), 1, "{inspections:?}");
        let Err(BuildFailure::Failed { message, .. }) = result else {
            panic!("expected a failure, got {result:?}");
        };
        assert!(message.contains("not a git repository"), "{message}");
    }

    #[test]
    fn newest_activation_tree_uses_only_the_newest_record_of_the_toplevel() {
        let record = |toplevel: &str, tree: Option<&str>| ActivationRecord {
            toplevel: toplevel.to_string(),
            revision: "deadbeef".to_string(),
            tree: tree.map(str::to_string),
        };
        let mut activations = vec![
            record("/nix/store/a-system", Some("old")),
            record("/nix/store/a-system", Some("new")),
            record("/nix/store/b-system", Some("other")),
        ];
        assert_eq!(
            newest_activation_tree(&activations, "/nix/store/a-system").as_deref(),
            Some("new")
        );
        assert_eq!(
            newest_activation_tree(&activations, "/nix/store/c-system"),
            None
        );

        activations.push(record("/nix/store/a-system", None));
        assert_eq!(
            newest_activation_tree(&activations, "/nix/store/a-system"),
            None
        );
    }

    struct FakeNotifications;

    #[zbus::interface(name = "org.freedesktop.Notifications")]
    impl FakeNotifications {
        #[allow(clippy::too_many_arguments)]
        async fn notify(
            &self,
            _app_name: String,
            _replaces_id: u32,
            _app_icon: String,
            _summary: String,
            _body: String,
            _actions: Vec<String>,
            _hints: std::collections::HashMap<String, zbus::zvariant::Value<'_>>,
            _expire_timeout: i32,
        ) -> u32 {
            1
        }
    }
}
