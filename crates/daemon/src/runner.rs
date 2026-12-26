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
use flake_updater_contracts::config::{Config, Selection, Ui};
use flake_updater_contracts::state::{
    ActivationRecord, BuildFailure, CheckReport, Context, Effect, Event, Fullscreen, Operation,
    Search,
};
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
            tokio::spawn(build_effect(shared, snapshot, target, events));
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
        } => {
            tokio::spawn(activate(shared, operation_id, toplevel, events));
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
            tokio::task::spawn_blocking(move || {
                flake_updater_nix::generations(&shared.paths, shared.config.kind).ok()
            })
            .then_send(events, Event::GenerationsRead);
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
    }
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

async fn build_effect(
    shared: Arc<Shared>,
    snapshot: Snapshot,
    target: String,
    events: mpsc::UnboundedSender<Event>,
) {
    let cancel = CancelToken::default();
    *shared.cancel.lock().await = Some(cancel.clone());
    let env = with_ssh_auth_sock(ssh_auth_sock(&shared).await);
    let result = tokio::task::spawn_blocking({
        let shared = Arc::clone(&shared);
        let events = events.clone();
        move || build(&shared, &snapshot, &target, &env, &cancel, &events)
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
    if let Some(revision) = assume_revision {
        running.revision = Some(revision);
    }

    repo.refresh().map_err(|e| e.0)?;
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
    events: mpsc::UnboundedSender<Event>,
) {
    match shared.activator.activate(&operation_id, &toplevel).await {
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
    let no_agent = matches!(error, ActivationError::NoAgent(_));
    let _ = events.send(Event::ActivationRefused {
        message: error.to_string(),
        no_agent,
    });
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
    let paths = shared.paths.clone();
    let restart_required =
        tokio::task::spawn_blocking(move || flake_updater_nix::restart_required(&paths))
            .await
            .unwrap_or(false);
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
        Arc::new(Shared {
            tools: NixTools::default(),
            paths: SystemPaths::detect(&dir),
            places: Places {
                home: dir.clone(),
                etc_nixos: dir.join("etc-nixos"),
            },
            activator: Activator::System,
            config: Config::from_json(r#"{"kind":"nixos"}"#).unwrap(),
            state_dir: dir,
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
