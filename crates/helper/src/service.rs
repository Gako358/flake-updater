//! The `io.github.gako358.FlakeUpdaterHelper1` system bus service: the
//! `serve` subcommand. Every method validates its own input strictly (no
//! flags, environment, profile or command beyond an operation id and, for
//! `Activate`, a toplevel path), checks polkit by system-bus-name, confirms
//! the caller is still there, and starts the fixed activation unit. `run`
//! itself never touches D-Bus; it lives in [`crate::runner`].

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use flake_updater_contracts::activation::{
    ActivationOutcome, ActivationReport, ActivationState, valid_operation_id,
};
use flake_updater_contracts::generations::{MAX_KEEP, MIN_KEEP};
use flake_updater_contracts::names::{
    POLKIT_ACTIVATE, POLKIT_CLEAN, POLKIT_ROLL_BACK, SYSTEM_ACTIVATION_UNIT,
};

use crate::polkit;
use crate::runner::{self, Tools};
use crate::validate;

const NO_AGENT_TEXT: &str = "No password dialog is available in this session. Start a polkit authentication agent and try again.";
const DISMISSED_TEXT: &str = "The password dialog was cancelled.";
const NOT_ALLOWED_ACTIVATE: &str = "You are not allowed to install system updates.";
const NOT_ALLOWED_CLEAN: &str = "You are not allowed to clean up this system.";
const BUSY_TEXT: &str = "Another update is already running.";
const CALLER_GONE_TEXT: &str = "The requesting process is no longer on the bus.";

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "io.github.gako358.FlakeUpdaterHelper1.Error")]
pub(crate) enum HelperError {
    #[zbus(error)]
    ZBus(zbus::Error),
    NoAgent(String),
    NotAuthorized(String),
    InvalidArgument(String),
    Busy(String),
    UnknownOperation(String),
    NoRollBack(String),
    Failed(String),
    NothingToDo(String),
}

/// How long `serve` waits with no activity and no open dialog before
/// exiting.
pub(crate) const IDLE_EXIT: Duration = Duration::from_secs(60);

/// Whether the idle-exit loop in `serve` should stop the process now:
/// never while a dialog is open, however long the user takes to type
/// their password.
pub(crate) fn should_exit_idle(dialog_open: bool, idle: Duration) -> bool {
    !dialog_open && idle >= IDLE_EXIT
}

pub(crate) struct Helper {
    tools: Tools,
    open_dialogs: Arc<Mutex<HashSet<u32>>>,
    last_activity: Arc<Mutex<Instant>>,
}

impl Helper {
    /// `last_activity` and `open_dialogs` are shared with the idle-exit
    /// loop in `serve`, so they are caller-provided rather than created
    /// here: the loop must not exit while a dialog is open, however long
    /// the user takes to type their password.
    pub(crate) fn new(
        tools: Tools,
        last_activity: Arc<Mutex<Instant>>,
        open_dialogs: Arc<Mutex<HashSet<u32>>>,
    ) -> Self {
        Helper {
            tools,
            open_dialogs,
            last_activity,
        }
    }

    fn touch(&self) {
        *self.last_activity.lock().expect("lock poisoned") = Instant::now();
    }

    fn begin_dialog(&self, uid: u32) -> Result<(), HelperError> {
        let mut dialogs = self.open_dialogs.lock().expect("lock poisoned");
        if dialogs.insert(uid) {
            Ok(())
        } else {
            Err(HelperError::Busy(BUSY_TEXT.to_string()))
        }
    }

    /// Restarts the idle timer once the last open dialog ends, so the full
    /// idle grace period only starts counting after that, not from
    /// whenever this operation happened to begin.
    fn end_dialog(&self, uid: u32) {
        let mut dialogs = self.open_dialogs.lock().expect("lock poisoned");
        dialogs.remove(&uid);
        let dialogs_open = !dialogs.is_empty();
        drop(dialogs);
        if !dialogs_open {
            self.touch();
        }
    }
}

#[zbus::interface(name = "io.github.gako358.FlakeUpdaterHelper1")]
impl Helper {
    async fn activate(
        &self,
        operation_id: String,
        toplevel: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> Result<(), HelperError> {
        self.handle_activate(operation_id, toplevel, &header, connection, "activate")
            .await
    }

    #[zbus(name = "ActivateAtBoot")]
    async fn activate_at_boot(
        &self,
        operation_id: String,
        toplevel: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> Result<(), HelperError> {
        self.handle_activate(operation_id, toplevel, &header, connection, "activate-boot")
            .await
    }

    #[zbus(name = "RollBack")]
    async fn roll_back(
        &self,
        operation_id: String,
        failed_operation_id: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> Result<(), HelperError> {
        self.touch();
        let sender = sender_of(&header)?;
        if !valid_operation_id(&operation_id) || !valid_operation_id(&failed_operation_id) {
            return Err(HelperError::InvalidArgument(
                "the operation id is not valid".to_string(),
            ));
        }
        let uid = connection_uid(connection, sender).await?;
        let Some(record) = runner::load_rollback(&self.tools) else {
            return Err(HelperError::NoRollBack(
                "no rollback record was found".to_string(),
            ));
        };
        if !rollback_matches(&record, &failed_operation_id, uid) {
            return Err(HelperError::NoRollBack(
                "the rollback record does not match".to_string(),
            ));
        }
        if !runner::can_roll_back(&self.tools, &record) {
            return Err(HelperError::NoRollBack(
                "the system was changed in another way".to_string(),
            ));
        }
        self.begin_dialog(uid)?;
        let result = self
            .authorize_and_roll_back(connection, sender, uid, &operation_id, &record.toplevel)
            .await;
        self.end_dialog(uid);
        result
    }

    async fn clean(
        &self,
        operation_id: String,
        keep: u32,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> Result<(), HelperError> {
        self.touch();
        let sender = sender_of(&header)?;
        if !valid_operation_id(&operation_id) {
            return Err(HelperError::InvalidArgument(
                "the operation id is not valid".to_string(),
            ));
        }
        if !validate::valid_keep(keep) {
            return Err(HelperError::InvalidArgument(format!(
                "keep must be {MIN_KEEP} to {MAX_KEEP}"
            )));
        }
        let uid = connection_uid(connection, sender).await?;
        let set = runner::read_generation_set(&self.tools).map_err(|error| {
            HelperError::Failed(format!("could not read the generations: {error}"))
        })?;
        let removable = set.removable(keep);
        if removable.is_empty() {
            return Err(HelperError::NothingToDo(
                "there is nothing to clean up".to_string(),
            ));
        }
        self.begin_dialog(uid)?;
        let result = self
            .authorize_and_clean(connection, sender, uid, &operation_id, keep, &removable)
            .await;
        self.end_dialog(uid);
        result
    }

    #[zbus(name = "GetOperation")]
    async fn get_operation(
        &self,
        operation_id: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> Result<String, HelperError> {
        self.touch();
        let sender = sender_of(&header)?;
        if !valid_operation_id(&operation_id) {
            return Err(HelperError::InvalidArgument(
                "the operation id is not valid".to_string(),
            ));
        }
        let uid = connection_uid(connection, sender).await?;
        let Some(mut report) = runner::read_report(&self.tools, &operation_id) else {
            return Err(HelperError::UnknownOperation(
                "no such operation".to_string(),
            ));
        };
        if report.uid != uid && uid != 0 {
            return Err(HelperError::UnknownOperation(
                "no such operation".to_string(),
            ));
        }
        if report.state == ActivationState::Running
            && !unit_exists(connection, SYSTEM_ACTIVATION_UNIT).await
        {
            // The runner may have finished and its unit may have been
            // collected between the read above and this check: re-read
            // before concluding it crashed.
            let refreshed = runner::read_report(&self.tools, &operation_id);
            report = resolve_running_report(report, refreshed);
        }
        Ok(serde_json::to_string(&report).expect("an ActivationReport always serializes"))
    }

    #[zbus(property)]
    async fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }
}

impl Helper {
    /// Shared by the `Activate` and `ActivateAtBoot` D-Bus methods: same
    /// validation, polkit action and one-dialog limit, differing only in
    /// which runner subcommand starts.
    async fn handle_activate(
        &self,
        operation_id: String,
        toplevel: String,
        header: &zbus::message::Header<'_>,
        connection: &zbus::Connection,
        subcommand: &str,
    ) -> Result<(), HelperError> {
        self.touch();
        let sender = sender_of(header)?;
        if !valid_operation_id(&operation_id) {
            return Err(HelperError::InvalidArgument(
                "the operation id is not valid".to_string(),
            ));
        }
        if validate::check_toplevel(
            &toplevel,
            &self.tools.current_system_file,
            self.tools.required_owner,
            &self.tools.store_prefix,
        )
        .is_err()
        {
            return Err(HelperError::InvalidArgument(
                "the path is not a valid system toplevel".to_string(),
            ));
        }
        let uid = connection_uid(connection, sender).await?;
        self.begin_dialog(uid)?;
        let result = self
            .authorize_and_activate(
                connection,
                sender,
                uid,
                &operation_id,
                &toplevel,
                subcommand,
            )
            .await;
        self.end_dialog(uid);
        result
    }

    async fn authorize_and_activate(
        &self,
        connection: &zbus::Connection,
        sender: &str,
        uid: u32,
        operation_id: &str,
        toplevel: &str,
        subcommand: &str,
    ) -> Result<(), HelperError> {
        let system = name_after_hash(toplevel);
        authorize(
            connection,
            sender,
            POLKIT_ACTIVATE,
            &[("system", &system)],
            NOT_ALLOWED_ACTIVATE,
        )
        .await?;
        start_runner(subcommand, &[operation_id, &uid.to_string(), toplevel]).await
    }

    async fn authorize_and_roll_back(
        &self,
        connection: &zbus::Connection,
        sender: &str,
        uid: u32,
        operation_id: &str,
        toplevel: &str,
    ) -> Result<(), HelperError> {
        let system = name_after_hash(toplevel);
        authorize(
            connection,
            sender,
            POLKIT_ROLL_BACK,
            &[("system", &system)],
            NOT_ALLOWED_ACTIVATE,
        )
        .await?;
        start_runner("roll-back", &[operation_id, &uid.to_string()]).await
    }

    async fn authorize_and_clean(
        &self,
        connection: &zbus::Connection,
        sender: &str,
        uid: u32,
        operation_id: &str,
        keep: u32,
        removable: &[u32],
    ) -> Result<(), HelperError> {
        let remove = removable.len().to_string();
        let keep_text = keep.to_string();
        authorize(
            connection,
            sender,
            POLKIT_CLEAN,
            &[("remove", &remove), ("keep", &keep_text)],
            NOT_ALLOWED_CLEAN,
        )
        .await?;
        let numbers = removable
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        start_runner(
            "clean",
            &[operation_id, &uid.to_string(), &keep.to_string(), &numbers],
        )
        .await
    }
}

async fn authorize(
    connection: &zbus::Connection,
    sender: &str,
    action_id: &str,
    details: &[(&str, &str)],
    denied_text: &str,
) -> Result<(), HelperError> {
    match polkit::check(connection, sender, action_id, details).await {
        polkit::Outcome::Authorized => {}
        polkit::Outcome::NoAgent => return Err(HelperError::NoAgent(NO_AGENT_TEXT.to_string())),
        polkit::Outcome::Dismissed => {
            return Err(HelperError::NotAuthorized(DISMISSED_TEXT.to_string()));
        }
        polkit::Outcome::Denied => return Err(HelperError::NotAuthorized(denied_text.to_string())),
    }
    if !name_has_owner(connection, sender).await {
        return Err(HelperError::NotAuthorized(CALLER_GONE_TEXT.to_string()));
    }
    Ok(())
}

/// The toplevel/profile paths themselves are never passed as flags here,
/// so this needs no [`Tools`]: the runner it starts resolves them itself
/// via [`Tools::real`].
async fn start_runner(subcommand: &str, args: &[&str]) -> Result<(), HelperError> {
    let exe = std::env::current_exe().map_err(|error| HelperError::Failed(error.to_string()))?;
    let mut cmd = tokio::process::Command::new("systemd-run");
    cmd.env_clear();
    let path = std::env::var("PATH").unwrap_or_default();
    cmd.env("PATH", &path);
    cmd.arg(format!("--unit={SYSTEM_ACTIVATION_UNIT}"));
    cmd.args([
        "--collect",
        "--quiet",
        "--no-ask-password",
        "--service-type=exec",
    ]);
    cmd.arg(format!("--setenv=PATH={path}"));
    cmd.arg("--setenv=NIXOS_INSTALL_BOOTLOADER=0");
    cmd.arg("--");
    cmd.arg(exe);
    cmd.arg("run");
    cmd.arg(subcommand);
    cmd.args(args);
    let output = cmd
        .output()
        .await
        .map_err(|error| HelperError::Failed(error.to_string()))?;
    if output.status.success() {
        Ok(())
    } else if String::from_utf8_lossy(&output.stderr).contains("already exists") {
        Err(HelperError::Busy(BUSY_TEXT.to_string()))
    } else {
        Err(HelperError::Failed(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ))
    }
}

/// Whether `record` is the one `failed_operation_id` refers to, for `uid`.
/// `record.operation_id` identifies the failed activation being rolled back
/// from and is independent of this `RollBack` call's own `operation_id`, so
/// a fresh retry with the same `failed_operation_id` still matches.
fn rollback_matches(record: &runner::RollbackRecord, failed_operation_id: &str, uid: u32) -> bool {
    record.operation_id == failed_operation_id && record.uid == uid
}

/// Resolves a `GetOperation` reply once the activation unit was found gone
/// while `initial` still said `Running`. `refreshed` is a second,
/// just-taken read of the report file: if the runner finished (and its
/// `--collect`ed unit disappeared) in the window between the first read
/// and the unit check, that finished report is the truth, not a
/// synthesized crash.
fn resolve_running_report(
    initial: ActivationReport,
    refreshed: Option<ActivationReport>,
) -> ActivationReport {
    let mut report = refreshed.unwrap_or(initial);
    if report.state == ActivationState::Running {
        report.state = ActivationState::Finished;
        report.outcome = Some(ActivationOutcome::Failed);
        report.message = Some("The runner process ended unexpectedly.".to_string());
    }
    report
}

fn sender_of<'h>(header: &'h zbus::message::Header<'_>) -> Result<&'h str, HelperError> {
    header
        .sender()
        .map(|name| name.as_str())
        .ok_or_else(|| HelperError::NotAuthorized("the caller has no unique name".to_string()))
}

async fn connection_uid(connection: &zbus::Connection, sender: &str) -> Result<u32, HelperError> {
    let bus_name: zbus::names::BusName = sender
        .try_into()
        .map_err(|_| HelperError::Failed("invalid sender".to_string()))?;
    let proxy = zbus::fdo::DBusProxy::new(connection)
        .await
        .map_err(|error| HelperError::Failed(error.to_string()))?;
    proxy
        .get_connection_unix_user(bus_name)
        .await
        .map_err(|error| HelperError::Failed(error.to_string()))
}

async fn name_has_owner(connection: &zbus::Connection, sender: &str) -> bool {
    let Ok(bus_name) = zbus::names::BusName::try_from(sender) else {
        return false;
    };
    let Ok(proxy) = zbus::fdo::DBusProxy::new(connection).await else {
        return false;
    };
    proxy.name_has_owner(bus_name).await.unwrap_or(false)
}

async fn unit_exists(connection: &zbus::Connection, unit: &str) -> bool {
    connection
        .call_method(
            Some("org.freedesktop.systemd1"),
            "/org/freedesktop/systemd1",
            Some("org.freedesktop.systemd1.Manager"),
            "GetUnit",
            &(unit,),
        )
        .await
        .is_ok()
}

/// The store name after the hash, for the polkit dialog's `$(system)`.
fn name_after_hash(toplevel: &str) -> String {
    const SKIP: usize = 32 + 1; // hash + '-'
    toplevel
        .strip_prefix("/nix/store/")
        .and_then(|rest| rest.get(SKIP..))
        .unwrap_or(toplevel)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_after_hash_strips_the_store_prefix_and_hash() {
        let hash = "0123456789abcdfghijklmnpqrsvwxyz";
        assert_eq!(
            name_after_hash(&format!("/nix/store/{hash}-nixos-system-host-25.05")),
            "nixos-system-host-25.05"
        );
    }

    #[test]
    fn name_after_hash_falls_back_to_the_input_when_it_is_too_short() {
        assert_eq!(name_after_hash("not-a-store-path"), "not-a-store-path");
    }

    fn record(operation_id: &str, uid: u32) -> runner::RollbackRecord {
        runner::RollbackRecord {
            operation_id: operation_id.to_string(),
            uid,
            toplevel: "/nix/store/x-old".to_string(),
            settled: false,
            attempted: Vec::new(),
        }
    }

    #[test]
    fn rollback_matches_is_independent_of_this_calls_own_operation_id() {
        // `operation_id` (the new RollBack call's own id) never enters the
        // match: only `failed_operation_id` and `uid` do.
        let record = record("a123456789abcdef0123456789abcdef", 1000);
        assert!(rollback_matches(
            &record,
            "a123456789abcdef0123456789abcdef",
            1000
        ));
    }

    #[test]
    fn rollback_matches_rejects_a_wrong_failed_operation_id_or_uid() {
        let record = record("a123456789abcdef0123456789abcdef", 1000);
        assert!(!rollback_matches(
            &record,
            "b123456789abcdef0123456789abcdef",
            1000
        ));
        assert!(!rollback_matches(
            &record,
            "a123456789abcdef0123456789abcdef",
            2000
        ));
    }

    #[test]
    fn a_second_open_dialog_for_the_same_uid_is_busy_and_does_not_touch_the_idle_timer() {
        let last_activity = Arc::new(Mutex::new(Instant::now() - Duration::from_secs(120)));
        let open_dialogs = Arc::new(Mutex::new(HashSet::new()));
        let helper = Helper::new(Tools::real(), last_activity.clone(), open_dialogs.clone());

        helper.begin_dialog(1000).expect("first dialog opens");
        assert!(matches!(
            helper.begin_dialog(1000),
            Err(HelperError::Busy(_))
        ));
        // Still stale: opening (or failing to open) a dialog is not
        // activity on its own; only `touch()` (a method call) and ending
        // the last dialog restart the idle timer.
        assert!(last_activity.lock().unwrap().elapsed() >= Duration::from_secs(60));
    }

    #[test]
    fn ending_the_last_open_dialog_restarts_the_idle_timer() {
        let last_activity = Arc::new(Mutex::new(Instant::now() - Duration::from_secs(120)));
        let open_dialogs = Arc::new(Mutex::new(HashSet::new()));
        let helper = Helper::new(Tools::real(), last_activity.clone(), open_dialogs.clone());

        helper.begin_dialog(1000).expect("first dialog opens");
        helper
            .begin_dialog(2000)
            .expect("a different uid's dialog opens");
        helper.end_dialog(1000);
        // A dialog (2000's) is still open, so the timer must stay stale.
        assert!(last_activity.lock().unwrap().elapsed() >= Duration::from_secs(60));

        helper.end_dialog(2000);
        // The last dialog just closed: the idle grace period restarts.
        assert!(last_activity.lock().unwrap().elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn idle_exit_is_delayed_while_a_dialog_is_open() {
        assert!(!should_exit_idle(true, IDLE_EXIT));
        assert!(!should_exit_idle(true, Duration::from_secs(10_000)));
        assert!(should_exit_idle(false, IDLE_EXIT));
        assert!(!should_exit_idle(false, Duration::from_secs(1)));
    }

    fn report(state: ActivationState) -> ActivationReport {
        ActivationReport {
            operation_id: "a123456789abcdef0123456789abcdef".to_string(),
            uid: 1000,
            kind: flake_updater_contracts::activation::ActivationKind::Activate,
            state,
            outcome: None,
            exit_code: None,
            toplevel: "/nix/store/x-new".to_string(),
            previous_toplevel: None,
            profile_changed: true,
            message: Some("Activating".to_string()),
            failed_units: Vec::new(),
            log: Vec::new(),
            removed: 0,
            freed: None,
        }
    }

    #[test]
    fn resolve_running_report_uses_the_refreshed_finished_report() {
        let initial = report(ActivationState::Running);
        let mut finished = report(ActivationState::Finished);
        finished.outcome = Some(ActivationOutcome::Switched);

        let resolved = resolve_running_report(initial, Some(finished));

        assert_eq!(resolved.state, ActivationState::Finished);
        assert_eq!(resolved.outcome, Some(ActivationOutcome::Switched));
    }

    #[test]
    fn resolve_running_report_synthesizes_failed_when_still_running_after_a_reread() {
        let initial = report(ActivationState::Running);
        let still_running = report(ActivationState::Running);

        let resolved = resolve_running_report(initial, Some(still_running));

        assert_eq!(resolved.state, ActivationState::Finished);
        assert_eq!(resolved.outcome, Some(ActivationOutcome::Failed));
    }

    #[test]
    fn resolve_running_report_synthesizes_failed_when_the_reread_finds_nothing() {
        let initial = report(ActivationState::Running);

        let resolved = resolve_running_report(initial, None);

        assert_eq!(resolved.state, ActivationState::Finished);
        assert_eq!(resolved.outcome, Some(ActivationOutcome::Failed));
    }
}
