mod cli;
mod history;
mod runner;
mod service;
mod store;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use clap::Parser;
use tokio::sync::{Mutex, mpsc};

use cli::{Cli, Command, InternalHomeCommand};
use flake_updater_activation::{Activator, HomeCommand};
use flake_updater_contracts::activation::valid_operation_id;
use flake_updater_contracts::conditions::Conditions;
use flake_updater_contracts::config::{Config, Selection, TargetKind};
use flake_updater_contracts::history::HistoryEntry;
use flake_updater_contracts::names::DAEMON_NAME;
use flake_updater_contracts::state::{Context, Effect, Event};
use flake_updater_contracts::status::{Action, Phase, Popup, Status};
use flake_updater_desktop::Notifier;
use flake_updater_nix::{NixTools, SystemPaths};
use flake_updater_setup::Places;
use futures_util::StreamExt;

const DBUS_TIMEOUT: Duration = Duration::from_secs(10);

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Command::Daemon => run_daemon().await,
        Command::InternalHome { command } => run_internal_home(command),
        other => run_client(other).await,
    }
}

async fn run_client(command: Command) -> ExitCode {
    // A pure usage error: must not depend on whether a daemon is reachable.
    if let Command::Setup {
        configuration: Some(_),
        path: None,
    } = &command
    {
        eprintln!("flake-updater: --configuration needs a path");
        return ExitCode::from(2);
    }
    let connection = match connect_daemon().await {
        Ok(connection) => connection,
        Err(code) => return code,
    };
    let proxy = match daemon_proxy(&connection).await {
        Ok(proxy) => proxy,
        Err(code) => return code,
    };
    match command {
        Command::Status { json } => cmd_status(&proxy, json).await,
        Command::Watch { .. } => cmd_watch(&proxy).await,
        Command::Invoke { action } => send_action(&proxy, &action).await,
        Command::Check => send_action(&proxy, &Action::Check.to_string()).await,
        Command::Show => send_action(&proxy, &Action::Show.to_string()).await,
        Command::Test => send_action(&proxy, &Action::Test.to_string()).await,
        Command::Switch => send_action(&proxy, &Action::Switch.to_string()).await,
        Command::Update { clean } => cmd_update(&proxy, clean).await,
        Command::Clean { keep } => cmd_clean(&proxy, keep).await,
        Command::Setup {
            configuration,
            path,
        } => cmd_setup(&proxy, configuration, path).await,
        Command::Install { at_boot } => cmd_install(&proxy, at_boot).await,
        Command::History { json } => cmd_history(&proxy, json).await,
        Command::Daemon | Command::InternalHome { .. } => unreachable!(),
    }
}

async fn cmd_install(proxy: &service::FlakeUpdater1Proxy<'_>, at_boot: bool) -> ExitCode {
    let action = if at_boot {
        Action::InstallAtBoot
    } else {
        Action::Install
    };
    send_action(proxy, &action.to_string()).await
}

async fn connect_daemon() -> Result<zbus::Connection, ExitCode> {
    match tokio::time::timeout(DBUS_TIMEOUT, zbus::Connection::session()).await {
        Ok(Ok(connection)) => Ok(connection),
        _ => Err(ExitCode::from(3)),
    }
}

async fn daemon_proxy(
    connection: &zbus::Connection,
) -> Result<service::FlakeUpdater1Proxy<'_>, ExitCode> {
    match tokio::time::timeout(DBUS_TIMEOUT, service::FlakeUpdater1Proxy::new(connection)).await {
        Ok(Ok(proxy)) => Ok(proxy),
        _ => Err(ExitCode::from(3)),
    }
}

/// D-Bus error name suffixes map to exit codes 2 and 4; everything else the
/// daemon's object could return (a lost connection aside) is exit 1.
/// Returns a plain `u8` so the mapping itself stays unit-testable; `ExitCode`
/// has no `PartialEq`.
fn exit_code_for_error_name(name: &str) -> u8 {
    if name.ends_with(".Error.InvalidAction") {
        4
    } else if name == "org.freedesktop.DBus.Error.ServiceUnknown"
        || name == "org.freedesktop.DBus.Error.NameHasNoOwner"
    {
        3
    } else if name.ends_with(".Error.InvalidArgument") {
        2
    } else {
        1
    }
}

fn map_zbus_error(error: &zbus::Error) -> ExitCode {
    match error {
        zbus::Error::MethodError(name, _, _) => {
            ExitCode::from(exit_code_for_error_name(name.as_str()))
        }
        _ => ExitCode::FAILURE,
    }
}

async fn send_action(proxy: &service::FlakeUpdater1Proxy<'_>, action: &str) -> ExitCode {
    match tokio::time::timeout(DBUS_TIMEOUT, proxy.invoke(action)).await {
        Ok(Ok(())) => ExitCode::SUCCESS,
        Ok(Err(error)) => map_zbus_error(&error),
        Err(_) => ExitCode::from(3),
    }
}

async fn cmd_update(proxy: &service::FlakeUpdater1Proxy<'_>, clean: Option<u32>) -> ExitCode {
    let action = match clean {
        Some(keep) => Action::UpdateClean(keep).to_string(),
        None => Action::Update.to_string(),
    };
    send_action(proxy, &action).await
}

async fn cmd_clean(proxy: &service::FlakeUpdater1Proxy<'_>, keep: Option<u32>) -> ExitCode {
    let keep = keep.unwrap_or_else(|| keep_generations_from(&candidate_config_paths()));
    send_action(proxy, &Action::Clean(keep).to_string()).await
}

/// The configured `keep_generations` from the first readable path in
/// `paths`, used when a number is needed but the caller gave none. Falls
/// back to D20's default of 3 when none can be read (the client may run as
/// a different user than the daemon).
fn keep_generations_from(paths: &[PathBuf]) -> u32 {
    config_from_paths(paths)
        .map(|config| config.keep_generations)
        .unwrap_or(3)
}

async fn cmd_setup(
    proxy: &service::FlakeUpdater1Proxy<'_>,
    configuration: Option<String>,
    path: Option<String>,
) -> ExitCode {
    let Some(path) = path else {
        return send_action(proxy, &Action::Setup.to_string()).await;
    };
    let resolved = cli::resolve_setup_path(&path);
    let configuration = configuration.unwrap_or_default();
    match tokio::time::timeout(DBUS_TIMEOUT, proxy.choose(&resolved, &configuration)).await {
        Ok(Ok(())) => ExitCode::SUCCESS,
        Ok(Err(error)) => map_zbus_error(&error),
        Err(_) => ExitCode::from(3),
    }
}

async fn cmd_status(proxy: &service::FlakeUpdater1Proxy<'_>, json: bool) -> ExitCode {
    let text = match tokio::time::timeout(DBUS_TIMEOUT, proxy.get_status()).await {
        Ok(Ok(text)) => text,
        Ok(Err(error)) => return map_zbus_error(&error),
        Err(_) => return ExitCode::from(3),
    };
    if json {
        println!("{text}");
        return ExitCode::SUCCESS;
    }
    match serde_json::from_str::<Status>(&text) {
        Ok(status) => print_status_text(&status),
        Err(_) => println!("{text}"),
    }
    ExitCode::SUCCESS
}

fn print_status_text(status: &Status) {
    print_sanitized_lines(&status.view.title);
    if !status.view.message.is_empty() {
        print_sanitized_lines(&status.view.message);
    }
    for detail in &status.view.details {
        print_sanitized_lines(detail);
    }
    println!("Generations: {}", status.generations_total.unwrap_or(0));
    if let Some(cleanup) = &status.last_cleanup {
        match &cleanup.freed {
            Some(freed) => println!("Last clean-up: removed {}, freed {freed}.", cleanup.removed),
            None => println!("Last clean-up: removed {}.", cleanup.removed),
        }
    }
}

/// Removes every C0, DEL and C1 control character from `text`, so a commit
/// subject, package or unit name or error message cannot carry a terminal
/// escape sequence. Splits at line breaks first, so a multi-line error
/// still becomes one printed line per line of text, instead of one line
/// with the break silently swallowed by the same filter.
fn sanitized_lines(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split('\n')
        .map(|line| line.chars().filter(|c| !c.is_control()).collect())
}

fn print_sanitized_lines(text: &str) {
    for line in sanitized_lines(text) {
        println!("{line}");
    }
}

async fn cmd_history(proxy: &service::FlakeUpdater1Proxy<'_>, json: bool) -> ExitCode {
    let text = match tokio::time::timeout(DBUS_TIMEOUT, proxy.get_history()).await {
        Ok(Ok(text)) => text,
        Ok(Err(error)) => return map_zbus_error(&error),
        Err(_) => return ExitCode::from(3),
    };
    if json {
        println!("{text}");
        return ExitCode::SUCCESS;
    }
    match serde_json::from_str::<Vec<HistoryEntry>>(&text) {
        Ok(entries) => print_history_text(&entries),
        Err(_) => println!("{text}"),
    }
    ExitCode::SUCCESS
}

/// Newest first, each entry's header followed by `lines()` indented by two
/// spaces. A pure helper so the ordering and indentation are unit-testable
/// without a daemon.
fn history_lines(entries: &[HistoryEntry]) -> Vec<String> {
    if entries.is_empty() {
        return vec!["No updates have been installed yet.".to_string()];
    }
    let mut lines = Vec::new();
    for entry in entries.iter().rev() {
        let header = format!(
            "{}  {}  {}",
            flake_updater_desktop::local_time(entry.time),
            entry.title(),
            entry.revisions()
        );
        lines.extend(sanitized_lines(&header));
        for detail in entry.lines() {
            lines.extend(sanitized_lines(&detail).map(|line| format!("  {line}")));
        }
    }
    lines
}

fn print_history_text(entries: &[HistoryEntry]) {
    for line in history_lines(entries) {
        println!("{line}");
    }
}

async fn cmd_watch(proxy: &service::FlakeUpdater1Proxy<'_>) -> ExitCode {
    let current = match tokio::time::timeout(DBUS_TIMEOUT, proxy.get_status()).await {
        Ok(Ok(text)) => text,
        Ok(Err(error)) => return map_zbus_error(&error),
        Err(_) => return ExitCode::from(3),
    };
    println!("{current}");

    let mut stream = match tokio::time::timeout(DBUS_TIMEOUT, proxy.receive_status_changed()).await
    {
        Ok(Ok(stream)) => stream,
        Ok(Err(_)) => return ExitCode::FAILURE,
        Err(_) => return ExitCode::from(3),
    };
    while let Some(signal) = stream.next().await {
        if let Ok(args) = signal.args() {
            println!("{}", args.status);
        }
    }
    ExitCode::FAILURE
}

fn run_internal_home(command: InternalHomeCommand) -> ExitCode {
    let state_dir = store::resolve_dir();
    let home_command = match command {
        InternalHomeCommand::Activate {
            operation_id,
            generation,
        } => {
            if !valid_operation_id(&operation_id) {
                eprintln!("flake-updater: invalid operation id");
                return ExitCode::from(2);
            }
            HomeCommand::Activate {
                operation_id,
                generation,
            }
        }
        InternalHomeCommand::RollBack {
            operation_id,
            failed_operation_id,
        } => {
            if !valid_operation_id(&operation_id) || !valid_operation_id(&failed_operation_id) {
                eprintln!("flake-updater: invalid operation id");
                return ExitCode::from(2);
            }
            HomeCommand::RollBack {
                operation_id,
                failed_operation_id,
            }
        }
        InternalHomeCommand::Clean { operation_id, keep } => {
            if !valid_operation_id(&operation_id) {
                eprintln!("flake-updater: invalid operation id");
                return ExitCode::from(2);
            }
            HomeCommand::Clean { operation_id, keep }
        }
    };
    flake_updater_activation::run_home(home_command, &state_dir)
}

/// `$XDG_CONFIG_HOME`, or `$HOME/.config` per the XDG default when it is
/// unset or empty. Without this, a Home Manager daemon (which never sets
/// `XDG_CONFIG_HOME` itself) finds no configuration at all.
fn config_home_dir(xdg_config_home: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    if let Some(dir) = xdg_config_home.filter(|dir| !dir.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    home.filter(|home| !home.is_empty())
        .map(|home| PathBuf::from(home).join(".config"))
}

fn candidate_config_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Ok(path) = std::env::var("FLAKE_UPDATER_CONFIG")
        && !path.is_empty()
    {
        paths.push(PathBuf::from(path));
    }
    if let Some(dir) = config_home_dir(
        std::env::var("XDG_CONFIG_HOME").ok().as_deref(),
        std::env::var("HOME").ok().as_deref(),
    ) {
        paths.push(dir.join("flake-updater/config.json"));
    }
    paths.push(PathBuf::from("/etc/flake-updater/config.json"));
    paths
}

fn load_config() -> Result<Config, String> {
    config_from_paths(&candidate_config_paths())
}

fn config_from_paths(paths: &[PathBuf]) -> Result<Config, String> {
    for path in paths {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                return Config::from_json(&text)
                    .map_err(|error| format!("{}: {error}", path.display()));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("{}: {error}", path.display())),
        }
    }
    Err("no configuration file found".to_string())
}

fn expected_configuration_name(config: &Config) -> String {
    config.configuration.clone().unwrap_or_else(|| {
        flake_updater_setup::default_names(config)
            .into_iter()
            .next()
            .unwrap_or_default()
    })
}

fn status_info(
    config: &Config,
    state: &flake_updater_contracts::state::State,
    paths: &SystemPaths,
    conditions: Conditions,
) -> flake_updater_contracts::state::StatusInfo {
    flake_updater_contracts::state::StatusInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        kind: config.kind,
        preset: config.preset(),
        name: expected_configuration_name(config),
        keep_generations: config.keep_generations,
        last_check_text: state.last_check.map(flake_updater_desktop::local_time),
        conditions,
        restart_after_install: restart_after_install(config, state, paths),
        review: config.review_updates,
    }
}

/// Only NixOS can need a restart; Home Manager never does. `operation`'s
/// `toplevel` is the build a `ready` status would offer to install.
fn restart_after_install(
    config: &Config,
    state: &flake_updater_contracts::state::State,
    paths: &SystemPaths,
) -> bool {
    if config.kind != TargetKind::Nixos {
        return false;
    }
    let Some(toplevel) = state
        .operation
        .as_ref()
        .and_then(|operation| operation.toplevel.as_deref())
    else {
        return false;
    };
    flake_updater_nix::needs_restart(paths, Path::new(toplevel))
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

/// A fresh 32-lowercase-hex id for every `Context`, so the engine can use it
/// whenever it starts a new operation. `/dev/urandom` avoids adding a `rand`
/// dependency for this single use.
fn fresh_operation_id() -> String {
    use std::io::Read;
    let mut bytes = [0u8; 16];
    if std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .is_err()
    {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        bytes.copy_from_slice(&nanos.to_le_bytes()[..16]);
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn read_boot_id() -> String {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .unwrap_or_default()
        .trim()
        .to_string()
}

async fn resolve_current_ui(
    session: &zbus::Connection,
    config: &Config,
) -> flake_updater_contracts::config::Ui {
    let desktop = flake_updater_desktop::desktop(session).await;
    flake_updater_desktop::resolve_ui(config.ui, &desktop)
}

fn build_context(
    state: &flake_updater_contracts::state::State,
    config: &Config,
    boot_id: &str,
    ui: flake_updater_contracts::config::Ui,
) -> Context {
    let now = unix_now();
    Context {
        now,
        tomorrow: flake_updater_desktop::tomorrow_morning(now),
        boot_id: boot_id.to_string(),
        fresh_id: fresh_operation_id(),
        interval_seconds: i64::from(config.interval_minutes) * 60,
        ui,
        kind: config.kind,
        preset: config.preset(),
        review: config.review_updates,
        selection_valid: state
            .selection
            .as_ref()
            .is_some_and(|selection| accepts_resolved(config, selection)),
    }
}

#[cfg(unix)]
fn is_root_owned(path: &std::path::Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path)
        .map(|metadata| metadata.uid() == 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_root_owned(_path: &std::path::Path) -> bool {
    false
}

/// Builds the config to compare `selection` against, adjusting `checkout`
/// (and `remote`, to keep `preset()` consistent) for whichever of the
/// three cases `inspect` could have produced from the very same preset
/// folder: a symlink, a subfolder of the real checkout (recorded as
/// `flake_dir`), or a root-owned folder it could only read the remote and
/// branch of. Pure, so each case is testable without touching the
/// filesystem; `resolved_checkout` is `config.checkout` canonicalized by
/// the caller, `root_owned` and `folder_remote` likewise already read by
/// the caller (`folder_remote` is the folder's own current remote, or
/// `None` when it could not be read).
///
/// For a root-owned folder, this only treats it as the selection's remote
/// mode when that folder's own remote still matches `selection.remote`:
/// otherwise the option was pointed at a different repository and the
/// selection must not silently keep following the old one. An explicit
/// `remote` option is left as the caller's own choice (`accepts` then
/// judges it normally); only an unset option is filled in from the
/// selection, so `preset()` still agrees with `selection.preset`.
fn config_for_acceptance(
    config: &Config,
    selection: &Selection,
    resolved_checkout: Option<&Path>,
    root_owned: bool,
    folder_remote: Option<&str>,
) -> Config {
    let mut adjusted = config.clone();
    let Some(resolved) = resolved_checkout else {
        return adjusted;
    };
    let matches_subfolder = selection
        .checkout
        .as_ref()
        .map(|checkout| match &selection.flake_dir {
            Some(flake_dir) => checkout.join(flake_dir),
            None => checkout.clone(),
        })
        .as_deref()
        == Some(resolved);
    if Some(resolved) == selection.checkout.as_deref() || matches_subfolder {
        adjusted.checkout = selection.checkout.clone();
    } else if root_owned
        && selection.checkout.is_none()
        && folder_remote.is_some()
        && folder_remote == selection.remote.as_deref()
    {
        adjusted.checkout = None;
        if adjusted.remote.is_none() {
            adjusted.remote = selection.remote.clone();
        }
    }
    adjusted
}

/// `Config::accepts`, but resolving a preset `checkout` first: a symlink, a
/// subfolder, or a root-owned folder would otherwise never equal the
/// stored `selection`, sending every start back to setup. The contracts
/// crate itself is unchanged; this only adjusts a local copy of `config`.
fn accepts_resolved(config: &Config, selection: &Selection) -> bool {
    let Some(checkout) = &config.checkout else {
        return config.accepts(selection);
    };
    let resolved = checkout.canonicalize().ok();
    let root_owned = resolved.as_deref().is_some_and(is_root_owned);
    let folder_remote = if root_owned {
        resolved
            .as_deref()
            .and_then(|path| root_owned_remote(path, config.branch.as_deref(), &[]))
    } else {
        None
    };
    config_for_acceptance(
        config,
        selection,
        resolved.as_deref(),
        root_owned,
        folder_remote.as_deref(),
    )
    .accepts(selection)
}

/// The folder's own remote, read directly from its `.git/config` with
/// `git config --file`, run from `/` since a root-owned folder cannot be
/// entered with `git -C`. Local reads only, no network: `branch` (the
/// tracking branch to check first) comes from `config.branch` or the
/// folder's own `.git/HEAD`, never from a remote lookup.
fn root_owned_remote(
    folder: &Path,
    branch: Option<&str>,
    env: &[(String, String)],
) -> Option<String> {
    let git_config = folder.join(".git/config");
    let branch = branch
        .map(str::to_string)
        .or_else(|| read_head_branch(folder));
    if let Some(branch) = &branch
        && let Some(name) = git_config_get(&git_config, &format!("branch.{branch}.remote"), env)
        && let Some(url) = git_config_get(&git_config, &format!("remote.{name}.url"), env)
    {
        return Some(url);
    }
    if let Some(url) = git_config_get(&git_config, "remote.origin.url", env) {
        return Some(url);
    }
    let remotes = git_config_get_regexp(&git_config, r"^remote\..*\.url$", env);
    if remotes.len() == 1 {
        Some(remotes[0].1.clone())
    } else {
        None
    }
}

fn read_head_branch(folder: &Path) -> Option<String> {
    let text = std::fs::read_to_string(folder.join(".git/HEAD")).ok()?;
    text.trim()
        .strip_prefix("ref: refs/heads/")
        .map(str::to_string)
}

fn git_config_get(git_config: &Path, key: &str, env: &[(String, String)]) -> Option<String> {
    let mut cmd = flake_updater_git::command(Path::new("/"), env);
    cmd.args(["config", "--file"]);
    cmd.arg(git_config);
    cmd.args(["--get", key]);
    flake_updater_git::run(cmd, Duration::from_secs(10))
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn git_config_get_regexp(
    git_config: &Path,
    pattern: &str,
    env: &[(String, String)],
) -> Vec<(String, String)> {
    let mut cmd = flake_updater_git::command(Path::new("/"), env);
    cmd.args(["config", "--file"]);
    cmd.arg(git_config);
    cmd.args(["--get-regexp", pattern]);
    match flake_updater_git::run(cmd, Duration::from_secs(10)) {
        Ok(text) => text
            .lines()
            .filter_map(|line| line.split_once(' '))
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        Err(_) => Vec::new(),
    }
}

fn snapshot_of(state: &flake_updater_contracts::state::State) -> runner::Snapshot {
    runner::Snapshot {
        selection: state.selection.clone(),
        searched: state.searched.clone(),
        activations: state.activations.clone(),
        operation: state.operation.clone(),
    }
}

async fn publish_status(
    state: &flake_updater_contracts::state::State,
    shared: &Arc<runner::Shared>,
    conditions: Conditions,
    status_tx: &tokio::sync::watch::Sender<String>,
    limiter: &mut service::SignalLimiter,
    last_phase: &mut Phase,
    started: Instant,
) {
    let info = status_info(&shared.config, state, &shared.paths, conditions);
    let status = flake_updater_view::status(state, &info);
    let Ok(text) = serde_json::to_string(&status) else {
        return;
    };
    let _ = status_tx.send(text.clone());
    let force = *last_phase != state.phase;
    *last_phase = state.phase;
    if limiter.allow(started.elapsed(), force) {
        let _ = service::emit_status_changed(&shared.session, text).await;
    }
}

enum Outcome {
    Continue,
    Restart,
}

/// Runs `event` through the engine and persists the result, returning the
/// effects still to dispatch. Synchronous and dispatch-free on purpose: by
/// the time this returns, `state.json` already reflects `state`, and no
/// effect has had any chance to run yet, so the two can never race.
fn step_and_save(
    state: &mut flake_updater_contracts::state::State,
    event: Event,
    ctx: &Context,
    path: &Path,
) -> Result<Vec<Effect>, String> {
    // `BuildProgress` is excluded up front: `State.progress` is `#[serde(skip)]`,
    // so there is nothing to persist, and saving on every progress tick would
    // fsync far more often than needed.
    let is_build_progress = matches!(&event, Event::BuildProgress(_));
    let effects =
        flake_updater_engine::step(state, event, ctx).map_err(|error| error.to_string())?;
    // State is written by temp file, fsync and rename, before any effect runs.
    if !is_build_progress && let Err(error) = store::save(path, state) {
        eprintln!("flake-updater: failed to save state: {error}");
    }
    Ok(effects)
}

#[allow(clippy::too_many_arguments)]
async fn process_event(
    state: &mut flake_updater_contracts::state::State,
    event: Event,
    ctx: &Context,
    path: &Path,
    shared: &Arc<runner::Shared>,
    events_tx: &mpsc::UnboundedSender<Event>,
    status_tx: &tokio::sync::watch::Sender<String>,
    limiter: &mut service::SignalLimiter,
    last_phase: &mut Phase,
    started: Instant,
    conditions: Conditions,
) -> Result<Outcome, String> {
    let effects = step_and_save(state, event, ctx, path)?;
    let restart = effects
        .iter()
        .any(|effect| matches!(effect, Effect::RestartDaemon));
    publish_status(
        state, shared, conditions, status_tx, limiter, last_phase, started,
    )
    .await;
    for effect in effects {
        runner::dispatch(
            effect,
            Arc::clone(shared),
            snapshot_of(state),
            ctx.clone(),
            events_tx.clone(),
        );
    }
    Ok(if restart {
        Outcome::Restart
    } else {
        Outcome::Continue
    })
}

async fn run_daemon() -> ExitCode {
    let config = match load_config() {
        Ok(config) => config,
        Err(error) => {
            eprintln!("flake-updater: {error}");
            return ExitCode::FAILURE;
        }
    };

    let state_dir = store::resolve_dir();
    if let Err(error) = store::ensure_dir(&state_dir) {
        eprintln!(
            "flake-updater: cannot create {}: {error}",
            state_dir.display()
        );
        return ExitCode::FAILURE;
    }
    let path = store::state_path(&state_dir);
    let mut state = store::load(&path);

    let session = match zbus::Connection::session().await {
        Ok(session) => session,
        Err(error) => {
            eprintln!("flake-updater: cannot connect to the session bus: {error}");
            return ExitCode::FAILURE;
        }
    };
    let notifier = match Notifier::new(&session).await {
        Ok(notifier) => notifier,
        Err(error) => {
            eprintln!("flake-updater: cannot register for notifications: {error}");
            return ExitCode::FAILURE;
        }
    };

    let activator = match config.kind {
        TargetKind::Nixos => Activator::System,
        TargetKind::HomeManager => Activator::Home {
            state_dir: state_dir.clone(),
        },
    };
    let shared = Arc::new(runner::Shared {
        tools: NixTools::default(),
        paths: SystemPaths::detect(&state_dir),
        places: Places {
            home: PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/".to_string())),
            etc_nixos: PathBuf::from("/etc/nixos"),
        },
        activator,
        config,
        state_dir: state_dir.clone(),
        session: session.clone(),
        notifier: Arc::new(notifier),
        cancel: Mutex::new(None),
        last_notification_token: Mutex::new(None),
        pending_notification: Mutex::new(None),
    });

    let (events_tx, mut events_rx) = mpsc::unbounded_channel();
    let (requests_tx, mut requests_rx) = mpsc::unbounded_channel();

    let boot_id = read_boot_id();
    let mut ui = resolve_current_ui(&session, &shared.config).await;
    let mut conditions = flake_updater_desktop::conditions().await;

    // Computed, but neither saved nor dispatched, before the bus name is
    // claimed below: a client must never observe a status from before
    // this event, and a daemon that fails to claim the name must exit
    // without touching the state file or running any effect.
    let started_ctx = build_context(&state, &shared.config, &boot_id, ui);
    let started_effects = match flake_updater_engine::step(&mut state, Event::Started, &started_ctx)
    {
        Ok(effects) => effects,
        Err(error) => {
            eprintln!("flake-updater: Started was rejected: {error}");
            Vec::new()
        }
    };
    let restart = started_effects
        .iter()
        .any(|effect| matches!(effect, Effect::RestartDaemon));

    let initial_info = status_info(&shared.config, &state, &shared.paths, conditions);
    let initial_text = serde_json::to_string(&flake_updater_view::status(&state, &initial_info))
        .unwrap_or_default();
    let (status_tx, status_rx) = tokio::sync::watch::channel(initial_text);

    if let Err(error) = service::serve(
        &session,
        service::DaemonInterface {
            requests: requests_tx.clone(),
            status: status_rx,
            history_path: history::history_path(&state_dir),
        },
    )
    .await
    {
        eprintln!("flake-updater: cannot serve the D-Bus interface: {error}");
        return ExitCode::FAILURE;
    }
    if let Err(error) = session.request_name(DAEMON_NAME).await {
        eprintln!("flake-updater: cannot own {DAEMON_NAME}: {error}");
        return ExitCode::FAILURE;
    }

    if let Err(error) = store::save(&path, &state) {
        eprintln!("flake-updater: failed to save state: {error}");
    }
    for effect in started_effects {
        runner::dispatch(
            effect,
            Arc::clone(&shared),
            snapshot_of(&state),
            started_ctx.clone(),
            events_tx.clone(),
        );
    }
    if restart {
        return ExitCode::SUCCESS;
    }

    let started = Instant::now();
    let mut limiter = service::SignalLimiter::new();
    let mut last_phase = state.phase;

    loop {
        let tick_delay = if state.popup == Popup::Held {
            Duration::from_secs(5)
        } else {
            Duration::from_secs(30)
        };

        tokio::select! {
            _ = tokio::time::sleep(tick_delay) => {
                ui = resolve_current_ui(&session, &shared.config).await;
                conditions = flake_updater_desktop::conditions().await;
                let ctx = build_context(&state, &shared.config, &boot_id, ui);
                let outcome = process_event(&mut state, Event::Tick, &ctx, &path, &shared, &events_tx, &status_tx, &mut limiter, &mut last_phase, started, conditions).await;
                // A held popup is re-checked on every tick regardless of phase, so it
                // opens soon after the desktop starts, and a notification the
                // service was not yet listening for is not lost.
                if state.popup == Popup::Held {
                    runner::dispatch(Effect::ProbeFullscreen, Arc::clone(&shared), snapshot_of(&state), ctx.clone(), events_tx.clone());
                    tokio::spawn(runner::retry_pending_notification(Arc::clone(&shared), events_tx.clone()));
                }
                if matches!(outcome, Ok(Outcome::Restart)) {
                    break;
                }
            }
            Some(event) = events_rx.recv() => {
                let ctx = build_context(&state, &shared.config, &boot_id, ui);
                let outcome = process_event(&mut state, event, &ctx, &path, &shared, &events_tx, &status_tx, &mut limiter, &mut last_phase, started, conditions).await;
                if matches!(outcome, Ok(Outcome::Restart)) {
                    break;
                }
            }
            Some(request) = requests_rx.recv() => {
                let ctx = build_context(&state, &shared.config, &boot_id, ui);
                let outcome = process_event(&mut state, request.event, &ctx, &path, &shared, &events_tx, &status_tx, &mut limiter, &mut last_phase, started, conditions).await;
                let restart = matches!(outcome, Ok(Outcome::Restart));
                let _ = request.reply.send(outcome.map(|_| ()));
                if restart {
                    break;
                }
            }
            else => break,
        }
    }

    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use flake_updater_contracts::config::{TargetKind, Ui};
    use flake_updater_contracts::state::State;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn exit_code_maps_invalid_action_to_4() {
        assert_eq!(
            exit_code_for_error_name("io.github.gako358.FlakeUpdater1.Error.InvalidAction"),
            4
        );
    }

    #[test]
    fn exit_code_maps_invalid_argument_to_2() {
        assert_eq!(
            exit_code_for_error_name("io.github.gako358.FlakeUpdater1.Error.InvalidArgument"),
            2
        );
    }

    #[test]
    fn exit_code_maps_service_unknown_and_name_has_no_owner_to_3() {
        assert_eq!(
            exit_code_for_error_name("org.freedesktop.DBus.Error.ServiceUnknown"),
            3
        );
        assert_eq!(
            exit_code_for_error_name("org.freedesktop.DBus.Error.NameHasNoOwner"),
            3
        );
    }

    #[test]
    fn exit_code_falls_back_to_1_for_anything_else() {
        assert_eq!(
            exit_code_for_error_name("org.freedesktop.DBus.Error.Failed"),
            1
        );
    }

    #[test]
    fn fresh_operation_id_is_a_valid_operation_id() {
        let id = fresh_operation_id();
        assert!(valid_operation_id(&id), "{id} is not a valid operation id");
        assert_ne!(fresh_operation_id(), fresh_operation_id());
    }

    #[test]
    fn expected_configuration_name_falls_back_to_the_derived_default() {
        let config = Config::from_json(r#"{"kind":"nixos","host_name":"tuathaan"}"#).unwrap();
        assert_eq!(expected_configuration_name(&config), "tuathaan");

        let named = Config::from_json(r#"{"kind":"nixos","configuration":"my-host"}"#).unwrap();
        assert_eq!(expected_configuration_name(&named), "my-host");
    }

    #[test]
    fn build_context_never_resolves_ui_to_auto() {
        let config = Config::from_json(r#"{"kind":"nixos"}"#).unwrap();
        let ctx = build_context(&State::default(), &config, "boot-1", Ui::Panel);
        assert_eq!(ctx.ui, Ui::Panel);
        assert_eq!(ctx.boot_id, "boot-1");
        assert_eq!(ctx.kind, TargetKind::Nixos);
    }

    #[test]
    fn keep_generations_from_reads_the_configured_value() {
        let dir = scratch_dir();
        let config_path = dir.join("config.json");
        std::fs::write(&config_path, r#"{"kind":"nixos","keep_generations":7}"#).unwrap();

        assert_eq!(keep_generations_from(&[config_path]), 7);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn keep_generations_from_falls_back_to_3_without_a_configuration() {
        let dir = scratch_dir();
        assert_eq!(keep_generations_from(&[dir.join("does-not-exist.json")]), 3);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// AC-12: an update offered before a reboot must come back after the
    /// next start. `Started` with a saved `show` popup turns into `EnsureApp`
    /// (see `handle_started`), and `runner::ensure_app` reports `NoDesktop`
    /// when the daemon starts before any desktop exists (`default.target`).
    /// The popup must survive as `held`, then reopen once a desktop answers.
    #[test]
    fn a_saved_show_popup_survives_a_reboot_without_a_desktop_then_reopens() {
        // A valid, accepted selection, or `Started` forces phase `setup`
        // and recomputes the popup itself regardless of the saved value.
        let selection = flake_updater_contracts::config::Selection {
            checkout: Some(PathBuf::from("/etc/nixos")),
            remote: None,
            branch: "main".to_string(),
            flake_dir: None,
            configuration: "host".to_string(),
            preset: false,
        };
        let mut state = State {
            popup: Popup::Show,
            boot_id: "old-boot".to_string(),
            phase: Phase::Available,
            selection: Some(selection),
            ..State::default()
        };
        let config = Config::from_json(r#"{"kind":"nixos"}"#).unwrap();
        let ctx = build_context(&state, &config, "new-boot", Ui::Gtk);

        let effects = flake_updater_engine::step(&mut state, Event::Started, &ctx).unwrap();
        assert!(
            effects.contains(&Effect::EnsureApp),
            "a saved show popup must try to ensure the interface at start"
        );
        assert_eq!(state.boot_id, "new-boot");

        flake_updater_engine::step(
            &mut state,
            Event::Fullscreen(flake_updater_contracts::state::Fullscreen::NoDesktop),
            &ctx,
        )
        .unwrap();
        assert_eq!(
            state.popup,
            Popup::Held,
            "the popup must not be lost when there is no desktop yet"
        );

        let effects = flake_updater_engine::step(
            &mut state,
            Event::Fullscreen(flake_updater_contracts::state::Fullscreen::Inactive),
            &ctx,
        )
        .unwrap();
        assert_eq!(state.popup, Popup::Show);
        assert!(
            effects.contains(&Effect::OpenApp),
            "the interface must open once a desktop is reported"
        );
    }

    static SCRATCH_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn scratch_dir() -> PathBuf {
        let n = SCRATCH_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "flake-updater-main-test-{}-{n}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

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

    async fn test_shared(dir: &Path, session: zbus::Connection) -> Arc<runner::Shared> {
        Arc::new(runner::Shared {
            tools: NixTools::default(),
            paths: SystemPaths::detect(dir),
            places: Places {
                home: dir.to_path_buf(),
                etc_nixos: dir.join("etc-nixos"),
            },
            activator: Activator::System,
            config: Config::from_json(r#"{"kind":"nixos"}"#).unwrap(),
            state_dir: dir.to_path_buf(),
            session: session.clone(),
            notifier: Arc::new(
                flake_updater_desktop::Notifier::new(&session)
                    .await
                    .unwrap(),
            ),
            cancel: Mutex::new(None),
            last_notification_token: Mutex::new(None),
            pending_notification: Mutex::new(None),
        })
    }

    /// `step_and_save` must have written the new state to disk by the time
    /// it returns, before any of the effects it also returns could run (only
    /// `process_event`'s later, separate dispatch loop starts them). This
    /// calls `step_and_save` directly rather than `process_event`, so there
    /// is nothing dispatched at all yet to race against, proving the order
    /// without depending on timing.
    ///
    /// The comparison is normalized through one serialize/deserialize round
    /// trip on the expected side too: `State` has `#[serde(skip)]` fields
    /// (`setup.busy` among them) that never persist by design, so comparing
    /// the raw in-memory `state` against the loaded one would fail on those
    /// fields alone regardless of ordering. A bare `Event::Started` on the
    /// default state hits exactly this (it sets `setup.busy = true`), which
    /// is what made the previous version of this test meaningless once it
    /// actually ran under a real session bus instead of always skipping.
    #[test]
    fn step_and_save_writes_state_before_any_effect_could_run() {
        let dir = scratch_dir();
        let path = store::state_path(&dir);
        let selection = Selection {
            checkout: Some(PathBuf::from("/etc/nixos")),
            remote: None,
            branch: "main".to_string(),
            flake_dir: None,
            configuration: "host".to_string(),
            preset: false,
        };
        let mut state = State {
            popup: Popup::Held,
            phase: Phase::Available,
            selection: Some(selection),
            ..State::default()
        };
        let config = Config::from_json(r#"{"kind":"nixos"}"#).unwrap();
        let ctx = build_context(&state, &config, "boot-1", Ui::Gtk);

        let effects = step_and_save(&mut state, Event::Invoke(Action::Show), &ctx, &path).unwrap();

        assert_eq!(
            effects,
            vec![Effect::OpenApp, Effect::InspectLocal],
            "Action::Show must still produce an effect for there to be an order to prove"
        );
        assert_eq!(state.popup, Popup::Show, "the persisted field must change");

        let saved = store::load(&path);
        let expected: State =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert_eq!(saved, expected);

        std::fs::remove_dir_all(&dir).ok();
    }

    /// `BuildProgress` must not write `state.json`, since `State.progress`
    /// is `#[serde(skip)]` and there would be nothing new to persist, only
    /// an unnecessary fsync on every progress tick.
    #[tokio::test]
    async fn process_event_does_not_save_state_for_build_progress() {
        let dir = scratch_dir();
        let path = store::state_path(&dir);
        let mut state = State::default();
        let config = Config::from_json(r#"{"kind":"nixos"}"#).unwrap();
        let ctx = build_context(&state, &config, "boot-1", Ui::Gtk);

        if let Some(session) = session_for_test().await {
            let shared = test_shared(&dir, session).await;
            let (events_tx, _events_rx) = mpsc::unbounded_channel();
            let (status_tx, _status_rx) = tokio::sync::watch::channel(String::new());
            let mut limiter = service::SignalLimiter::new();
            let mut last_phase = state.phase;
            let started = Instant::now();
            let progress = flake_updater_contracts::status::Progress {
                percent: 42,
                text: "building".to_string(),
            };

            let _ = process_event(
                &mut state,
                Event::BuildProgress(progress),
                &ctx,
                &path,
                &shared,
                &events_tx,
                &status_tx,
                &mut limiter,
                &mut last_phase,
                started,
                Conditions::default(),
            )
            .await;

            assert!(!path.exists(), "BuildProgress must not write state.json");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn config_home_dir_falls_back_to_home_dot_config_without_xdg_config_home() {
        assert_eq!(
            config_home_dir(None, Some("/home/alice")),
            Some(PathBuf::from("/home/alice/.config"))
        );
        assert_eq!(
            config_home_dir(Some(""), Some("/home/alice")),
            Some(PathBuf::from("/home/alice/.config"))
        );
    }

    #[test]
    fn config_home_dir_prefers_xdg_config_home_when_set() {
        assert_eq!(
            config_home_dir(Some("/custom/config"), Some("/home/alice")),
            Some(PathBuf::from("/custom/config"))
        );
    }

    #[test]
    fn config_home_dir_is_none_without_either_variable() {
        assert_eq!(config_home_dir(None, None), None);
    }

    fn base_selection() -> Selection {
        Selection {
            checkout: Some(PathBuf::from("/persist/etc/nixos")),
            remote: None,
            branch: "main".to_string(),
            flake_dir: None,
            configuration: "host".to_string(),
            preset: true,
        }
    }

    #[test]
    fn config_for_acceptance_matches_a_resolved_symlink() {
        let config = Config::from_json(r#"{"kind":"nixos","checkout":"/etc/nixos"}"#).unwrap();
        let selection = base_selection();
        let resolved = PathBuf::from("/persist/etc/nixos");

        let adjusted = config_for_acceptance(&config, &selection, Some(&resolved), false, None);

        assert!(adjusted.accepts(&selection));
    }

    #[test]
    fn config_for_acceptance_matches_a_preset_subfolder() {
        let config =
            Config::from_json(r#"{"kind":"nixos","checkout":"/home/me/dotfiles/hosts/tuathaan"}"#)
                .unwrap();
        let selection = Selection {
            checkout: Some(PathBuf::from("/home/me/dotfiles")),
            flake_dir: Some("hosts/tuathaan".to_string()),
            ..base_selection()
        };
        let resolved = PathBuf::from("/home/me/dotfiles/hosts/tuathaan");

        let adjusted = config_for_acceptance(&config, &selection, Some(&resolved), false, None);

        assert!(adjusted.accepts(&selection));
    }

    #[test]
    fn config_for_acceptance_falls_back_to_remote_mode_for_a_root_owned_folder() {
        let config = Config::from_json(r#"{"kind":"nixos","checkout":"/etc/nixos"}"#).unwrap();
        let selection = Selection {
            checkout: None,
            remote: Some("https://example.invalid/repo.git".to_string()),
            ..base_selection()
        };
        let resolved = PathBuf::from("/etc/nixos");

        let adjusted = config_for_acceptance(
            &config,
            &selection,
            Some(&resolved),
            true,
            Some("https://example.invalid/repo.git"),
        );

        assert!(adjusted.accepts(&selection));
    }

    #[test]
    fn config_for_acceptance_still_rejects_a_selection_for_a_different_folder() {
        let config = Config::from_json(r#"{"kind":"nixos","checkout":"/etc/nixos"}"#).unwrap();
        let selection = Selection {
            checkout: Some(PathBuf::from("/home/someone/other-repo")),
            ..base_selection()
        };
        let resolved = PathBuf::from("/etc/nixos");

        let adjusted = config_for_acceptance(&config, &selection, Some(&resolved), false, None);

        assert!(!adjusted.accepts(&selection));
    }

    #[test]
    fn config_for_acceptance_rejects_a_root_owned_folder_whose_remote_changed() {
        // The option now points at a different root-owned folder: its own
        // remote no longer matches what `selection` remembers, so the old
        // selection must not be kept (the folder, not just its name, changed).
        let config = Config::from_json(r#"{"kind":"nixos","checkout":"/etc/nixos"}"#).unwrap();
        let selection = Selection {
            checkout: None,
            remote: Some("https://example.invalid/old-repo.git".to_string()),
            ..base_selection()
        };
        let resolved = PathBuf::from("/etc/nixos");

        let adjusted = config_for_acceptance(
            &config,
            &selection,
            Some(&resolved),
            true,
            Some("https://example.invalid/new-repo.git"),
        );

        assert!(!adjusted.accepts(&selection));
    }

    #[test]
    fn config_for_acceptance_rejects_a_root_owned_folder_whose_remote_could_not_be_read() {
        let config = Config::from_json(r#"{"kind":"nixos","checkout":"/etc/nixos"}"#).unwrap();
        let selection = Selection {
            checkout: None,
            remote: Some("https://example.invalid/repo.git".to_string()),
            ..base_selection()
        };
        let resolved = PathBuf::from("/etc/nixos");

        let adjusted = config_for_acceptance(&config, &selection, Some(&resolved), true, None);

        assert!(!adjusted.accepts(&selection));
    }

    #[test]
    fn config_for_acceptance_honours_an_explicit_remote_option_instead_of_overwriting_it() {
        // The folder's own remote still matches the selection, but the
        // config also sets `remote` explicitly to something else: that
        // option must not be silently replaced and ignored.
        let config = Config::from_json(
            r#"{"kind":"nixos","checkout":"/etc/nixos","remote":"https://example.invalid/other.git"}"#,
        )
        .unwrap();
        let selection = Selection {
            checkout: None,
            remote: Some("https://example.invalid/repo.git".to_string()),
            ..base_selection()
        };
        let resolved = PathBuf::from("/etc/nixos");

        let adjusted = config_for_acceptance(
            &config,
            &selection,
            Some(&resolved),
            true,
            Some("https://example.invalid/repo.git"),
        );

        assert_eq!(
            adjusted.remote.as_deref(),
            Some("https://example.invalid/other.git")
        );
        assert!(!adjusted.accepts(&selection));
    }

    #[test]
    fn config_for_acceptance_accepts_an_explicit_remote_option_that_matches() {
        let config = Config::from_json(
            r#"{"kind":"nixos","checkout":"/etc/nixos","remote":"https://example.invalid/repo.git"}"#,
        )
        .unwrap();
        let selection = Selection {
            checkout: None,
            remote: Some("https://example.invalid/repo.git".to_string()),
            ..base_selection()
        };
        let resolved = PathBuf::from("/etc/nixos");

        let adjusted = config_for_acceptance(
            &config,
            &selection,
            Some(&resolved),
            true,
            Some("https://example.invalid/repo.git"),
        );

        assert!(adjusted.accepts(&selection));
    }

    fn init_repo(dir: &Path) {
        assert!(
            std::process::Command::new("git")
                .args(["init", "--quiet", "-b", "main"])
                .current_dir(dir)
                .status()
                .unwrap()
                .success()
        );
    }

    fn add_remote(dir: &Path, name: &str, url: &str) {
        assert!(
            std::process::Command::new("git")
                .args(["remote", "add", name, url])
                .current_dir(dir)
                .status()
                .unwrap()
                .success()
        );
    }

    #[test]
    fn root_owned_remote_reads_the_sole_remote_from_the_config_file() {
        let dir = scratch_dir();
        init_repo(&dir);
        add_remote(&dir, "upstream", "https://example.invalid/repo.git");

        let remote = root_owned_remote(&dir, None, &[]);

        assert_eq!(remote.as_deref(), Some("https://example.invalid/repo.git"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn root_owned_remote_prefers_the_tracking_branchs_remote_over_origin() {
        let dir = scratch_dir();
        init_repo(&dir);
        add_remote(&dir, "origin", "https://example.invalid/origin.git");
        add_remote(&dir, "fork", "https://example.invalid/fork.git");
        assert!(
            std::process::Command::new("git")
                .args(["config", "branch.main.remote", "fork"])
                .current_dir(&dir)
                .status()
                .unwrap()
                .success()
        );

        let remote = root_owned_remote(&dir, Some("main"), &[]);

        assert_eq!(remote.as_deref(), Some("https://example.invalid/fork.git"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn root_owned_remote_is_none_with_two_unnamed_remotes_and_no_tracking_config() {
        let dir = scratch_dir();
        init_repo(&dir);
        add_remote(&dir, "upstream", "https://example.invalid/upstream.git");
        add_remote(&dir, "fork", "https://example.invalid/fork.git");

        // Neither is named "origin" and no `branch.main.remote` points at
        // either, so which one is "the" remote is genuinely ambiguous.
        let remote = root_owned_remote(&dir, Some("main"), &[]);

        assert_eq!(remote, None);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn accepts_resolved_follows_a_real_symlink_to_the_checkout() {
        let dir = scratch_dir();
        let real = dir.join("real");
        std::fs::create_dir_all(&real).unwrap();
        let link = dir.join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        let config = Config::from_json(&format!(
            r#"{{"kind":"nixos","checkout":{:?}}}"#,
            link.to_str().unwrap()
        ))
        .unwrap();
        let selection = Selection {
            checkout: Some(real.canonicalize().unwrap()),
            ..base_selection()
        };

        assert!(accepts_resolved(&config, &selection));

        std::fs::remove_dir_all(&dir).ok();
    }

    fn sample_history_entry(id: &str, time: i64) -> HistoryEntry {
        HistoryEntry {
            id: id.to_string(),
            time,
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

    #[test]
    fn sanitized_lines_strips_control_characters_and_splits_on_newlines() {
        let lines: Vec<String> =
            sanitized_lines("first\u{1b}[31m line\nsecond\u{07}\u{9b} line").collect();
        assert_eq!(
            lines,
            vec!["first[31m line".to_string(), "second line".to_string()]
        );
    }

    #[test]
    fn history_lines_reports_no_history_when_empty() {
        assert_eq!(
            history_lines(&[]),
            vec!["No updates have been installed yet.".to_string()]
        );
    }

    #[test]
    fn history_lines_print_newest_first() {
        let older = sample_history_entry("a", 1_700_000_000);
        let newer = sample_history_entry("b", 1_700_003_600);
        let entries = vec![older.clone(), newer.clone()];

        let lines = history_lines(&entries);

        assert!(lines[0].starts_with(&flake_updater_desktop::local_time(newer.time)));
        let older_header_index = lines
            .iter()
            .position(|line| line.starts_with(&flake_updater_desktop::local_time(older.time)))
            .expect("the older entry must still be printed");
        assert!(older_header_index > 0);
    }

    #[test]
    fn history_lines_indents_entry_detail_lines_by_two_spaces() {
        let mut entry = sample_history_entry("a", 1_700_000_000);
        entry.result = flake_updater_contracts::history::HistoryResult::Failed;
        entry.error = Some("boom".to_string());
        let detail_lines = entry.lines();
        assert!(
            !detail_lines.is_empty(),
            "a failed entry must report at least the error"
        );

        let lines = history_lines(&[entry]);

        for detail in detail_lines {
            assert!(lines.contains(&format!("  {detail}")));
        }
    }

    #[test]
    fn history_lines_strips_control_characters_from_a_commit_subject() {
        let mut entry = sample_history_entry("a", 1_700_000_000);
        entry.summary.commits = vec![flake_updater_contracts::status::Commit {
            id: "1234567abcdef".to_string(),
            subject: "Bump\u{1b}[31m nixpkgs\u{07}\u{9b}".to_string(),
            author: "someone".to_string(),
            time: 0,
        }];

        let lines = history_lines(&[entry]);

        let commit_line = lines
            .iter()
            .find(|line| line.contains("nixpkgs"))
            .expect("the commit line must still be printed");
        assert_eq!(commit_line, "  1234567 Bump[31m nixpkgs");
        assert!(!commit_line.contains('\u{1b}'));
        assert!(!commit_line.contains('\u{07}'));
        assert!(!commit_line.contains('\u{9b}'));
    }

    #[test]
    fn history_lines_splits_a_two_line_error_into_two_indented_lines() {
        let mut entry = sample_history_entry("a", 1_700_000_000);
        entry.result = flake_updater_contracts::history::HistoryResult::Failed;
        entry.error = Some("first line\nsecond line".to_string());

        let lines = history_lines(&[entry]);

        assert!(lines.contains(&"  first line".to_string()));
        assert!(lines.contains(&"  second line".to_string()));
        assert!(
            !lines.iter().any(|line| line.contains('\n')),
            "no printed line may still carry an embedded line break"
        );
    }

    #[test]
    fn restart_after_install_is_false_for_home_manager() {
        let config = Config::from_json(r#"{"kind":"home-manager"}"#).unwrap();
        let state = State {
            operation: Some(operation_with_toplevel("/nix/store/abc-system")),
            ..State::default()
        };
        let dir = scratch_dir();
        let paths = SystemPaths::detect(&dir);

        assert!(!restart_after_install(&config, &state, &paths));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn restart_after_install_is_false_without_a_built_toplevel() {
        let config = Config::from_json(r#"{"kind":"nixos"}"#).unwrap();
        let dir = scratch_dir();
        let paths = SystemPaths::detect(&dir);

        assert!(!restart_after_install(&config, &State::default(), &paths));
        std::fs::remove_dir_all(&dir).ok();
    }

    fn operation_with_toplevel(toplevel: &str) -> flake_updater_contracts::state::Operation {
        flake_updater_contracts::state::Operation {
            id: "0123456789abcdef0123456789abcdef".to_string(),
            roll_back_id: None,
            recorded_id: None,
            kind: flake_updater_contracts::state::OperationKind::Update,
            tree: None,
            at_boot: false,
            generation: None,
            target: flake_updater_contracts::state::Target {
                revision: "deadbeef".to_string(),
                commits: Vec::new(),
                commits_total: 0,
            },
            old_revision: None,
            toplevel: Some(toplevel.to_string()),
            previous_toplevel: None,
            summary: None,
            roll_back_available: false,
            rolled_back: false,
        }
    }
}
