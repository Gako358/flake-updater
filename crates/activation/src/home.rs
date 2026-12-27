use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use flake_updater_contracts::activation::{
    ActivationKind, ActivationOutcome, ActivationReport, ActivationState, parse_failed_units,
};
use flake_updater_contracts::generations::{Generation, GenerationSet, MAX_KEEP, MIN_KEEP};
use flake_updater_contracts::names::HOME_ACTIVATION_UNIT;
use serde_json::{Value, json};

use crate::ActivationError;

pub enum HomeCommand {
    Activate {
        operation_id: String,
        generation: String,
    },
    RollBack {
        operation_id: String,
        failed_operation_id: String,
    },
    Clean {
        operation_id: String,
        keep: u32,
    },
}

/// Files in `<state>/home/`, the same `settled` rule as the system runner.
pub fn run_home(command: HomeCommand, state_dir: &Path) -> ExitCode {
    match command {
        HomeCommand::Activate {
            operation_id,
            generation,
        } => run_activate(state_dir, operation_id, generation),
        HomeCommand::RollBack {
            operation_id,
            failed_operation_id,
        } => run_roll_back(state_dir, operation_id, failed_operation_id),
        HomeCommand::Clean { operation_id, keep } => run_clean(state_dir, operation_id, keep),
    }
}

// --- Activator::Home client side: spawns `internal-home ...` under systemd-run --user. ---

pub(crate) async fn spawn_activate(
    operation_id: &str,
    generation: &str,
) -> Result<(), ActivationError> {
    spawn_unit(&["internal-home", "activate", operation_id, generation]).await
}

pub(crate) async fn spawn_roll_back(
    state_dir: &Path,
    operation_id: &str,
    failed_operation_id: &str,
) -> Result<(), ActivationError> {
    if roll_back_target(state_dir, &home_profile(), failed_operation_id).is_none() {
        return Err(ActivationError::NoRollBack(
            crate::TEXT_NO_ROLLBACK.to_string(),
        ));
    }
    spawn_unit(&[
        "internal-home",
        "roll-back",
        operation_id,
        failed_operation_id,
    ])
    .await
}

pub(crate) async fn spawn_clean(
    state_dir: &Path,
    operation_id: &str,
    keep: u32,
) -> Result<bool, ActivationError> {
    let keep = keep.clamp(MIN_KEEP, MAX_KEEP);
    let profile = home_profile();
    let set = generation_set(&profile, protected_toplevels(state_dir, &profile));
    if set.removable(keep).is_empty() {
        return Ok(false);
    }
    spawn_unit(&["internal-home", "clean", operation_id, &keep.to_string()]).await?;
    Ok(true)
}

/// A runner killed by logout or reboot leaves its report `Running` forever. If the unit is
/// gone, read once more (the runner may just be writing its final report) and, if it is still
/// `Running`, report it as finished and failed instead, like the helper does for the system.
pub(crate) fn read_report(
    state_dir: &Path,
    operation_id: &str,
) -> Result<Option<ActivationReport>, ActivationError> {
    let Some(report) = read_report_file(state_dir, operation_id)? else {
        return Ok(None);
    };
    if report.state != ActivationState::Running || !home_unit_is_gone() {
        return Ok(Some(report));
    }
    let Some(report) = read_report_file(state_dir, operation_id)? else {
        return Ok(None);
    };
    Ok(Some(resolve_stale_report(report, true)))
}

fn read_report_file(
    state_dir: &Path,
    operation_id: &str,
) -> Result<Option<ActivationReport>, ActivationError> {
    match fs::read(report_path(state_dir, operation_id)) {
        Ok(data) => serde_json::from_slice(&data)
            .map(Some)
            .map_err(|error| ActivationError::Unavailable(error.to_string())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(ActivationError::Unavailable(error.to_string())),
    }
}

/// The pure decision behind `read_report`'s staleness check, testable without systemd.
fn resolve_stale_report(mut report: ActivationReport, unit_is_gone: bool) -> ActivationReport {
    if report.state == ActivationState::Running && unit_is_gone {
        report.state = ActivationState::Finished;
        report.outcome = Some(ActivationOutcome::Failed);
        report.message = Some("The runner was interrupted.".to_string());
    }
    report
}

/// `--collect` removes the unit once it stops, whatever the outcome, so "not active" here
/// means the runner is gone, including when logout or reboot killed it outright.
fn home_unit_is_gone() -> bool {
    !Command::new("systemctl")
        .arg("--user")
        .arg("is-active")
        .arg("--quiet")
        .arg(HOME_ACTIVATION_UNIT)
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

async fn spawn_unit(args: &[&str]) -> Result<(), ActivationError> {
    let exe =
        std::env::current_exe().map_err(|error| ActivationError::Unavailable(error.to_string()))?;
    let path = std::env::var("PATH").unwrap_or_default();
    let output = tokio::process::Command::new("systemd-run")
        .arg("--user")
        .arg("--unit=flake-updater-home-activation.service")
        .arg("--collect")
        .arg("--quiet")
        .arg("--no-ask-password")
        .arg("--service-type=exec")
        .arg(format!("--setenv=PATH={path}"))
        .arg("--")
        .arg(exe)
        .args(args)
        .output()
        .await
        .map_err(|error| ActivationError::Unavailable(error.to_string()))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(ActivationError::Unavailable(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ))
    }
}

// --- Paths within `<state>/home/`. ---

fn home_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("home")
}

fn rollback_path(state_dir: &Path) -> PathBuf {
    home_dir(state_dir).join("rollback.json")
}

fn report_path(state_dir: &Path, operation_id: &str) -> PathBuf {
    home_dir(state_dir).join(format!("{operation_id}.json"))
}

fn write_json(path: &Path, value: &Value) -> std::io::Result<()> {
    let dir = path.parent().expect("report paths always have a parent");
    fs::create_dir_all(dir)?;
    let temp = path.with_extension("tmp");
    fs::write(&temp, serde_json::to_vec(value).unwrap_or_default())?;
    fs::rename(&temp, path)
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn read_rollback(state_dir: &Path) -> Option<Value> {
    read_json(&rollback_path(state_dir))
}

/// Fields: `operation_id`, `toplevel`, `settled`, `attempted`. The same rules as the system's
/// record, minus `uid`, which is system-only. `attempted` missing in JSON reads as empty,
/// meaning unknown: a record written before this field existed.
struct RollbackRecord {
    operation_id: String,
    toplevel: String,
    settled: bool,
    attempted: Vec<String>,
}

impl RollbackRecord {
    fn from_value(value: &Value) -> Option<RollbackRecord> {
        Some(RollbackRecord {
            operation_id: value.get("operation_id")?.as_str()?.to_string(),
            toplevel: value.get("toplevel")?.as_str()?.to_string(),
            settled: value.get("settled")?.as_bool()?,
            attempted: value
                .get("attempted")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
        })
    }

    fn to_value(&self) -> Value {
        json!({
            "operation_id": self.operation_id,
            "toplevel": self.toplevel,
            "settled": self.settled,
            "attempted": self.attempted,
        })
    }
}

fn read_rollback_record(state_dir: &Path) -> Option<RollbackRecord> {
    RollbackRecord::from_value(&read_rollback(state_dir)?)
}

fn write_rollback_record(state_dir: &Path, record: &RollbackRecord) -> std::io::Result<()> {
    write_json(&rollback_path(state_dir), &record.to_value())
}

fn rollback_toplevel(state_dir: &Path) -> Option<String> {
    read_rollback_record(state_dir).map(|record| record.toplevel)
}

/// Continues an existing unsettled record only while the current profile is still one it
/// already knows about (its own `toplevel`, or something in `attempted`); otherwise starts a
/// fresh record with the current profile as `toplevel`. Either way, `target` is appended to
/// `attempted` before the profile is set. Returns whether an existing record was continued,
/// meaning the profile was already left changed by an earlier, still-unsettled, operation.
fn start_rollback_record(
    state_dir: &Path,
    operation_id: &str,
    current: Option<&str>,
    target: &str,
) -> std::io::Result<bool> {
    let existing = read_rollback_record(state_dir)
        .filter(|record| !record.settled)
        .filter(|record| can_continue(record, current));
    let continuing = existing.is_some();

    let mut record = existing.unwrap_or_else(|| RollbackRecord {
        operation_id: operation_id.to_string(),
        toplevel: current.unwrap_or_default().to_string(),
        settled: false,
        attempted: Vec::new(),
    });
    record.operation_id = operation_id.to_string();
    if continuing
        && record.attempted.is_empty()
        && let Some(current) = current
    {
        record.attempted.push(current.to_string());
    }
    record.attempted.push(target.to_string());
    write_rollback_record(state_dir, &record)?;
    Ok(continuing)
}

fn can_continue(record: &RollbackRecord, current: Option<&str>) -> bool {
    record.attempted.is_empty()
        || current.is_some_and(|value| record.attempted.iter().any(|a| a == value))
}

/// Refuses a roll back when the profile was changed another way, and also requires the
/// target generation to still exist. Used both before spawning the roll-back unit and inside
/// it; never changes `operation_id`, so a retried roll back with a fresh operation id still
/// matches the same record.
fn roll_back_target(state_dir: &Path, profile: &Path, failed_operation_id: &str) -> Option<String> {
    let record = read_rollback_record(state_dir)?;
    if record.operation_id != failed_operation_id {
        return None;
    }
    if !can_roll_back(&record, current_toplevel(profile).as_deref()) {
        return None;
    }
    Path::new(&record.toplevel)
        .exists()
        .then_some(record.toplevel)
}

fn can_roll_back(record: &RollbackRecord, current: Option<&str>) -> bool {
    record.attempted.is_empty()
        || current.is_some_and(|value| {
            record.attempted.iter().any(|a| a == value) || value == record.toplevel
        })
}

/// Set unless the outcome is failed.
fn mark_settled(state_dir: &Path, settled: bool) {
    if let Some(mut record) = read_rollback_record(state_dir) {
        record.settled = settled;
        let _ = write_rollback_record(state_dir, &record);
    }
}

fn write_report(state_dir: &Path, report: &ActivationReport) {
    if let Ok(value) = serde_json::to_value(report) {
        let _ = write_json(&report_path(state_dir, &report.operation_id), &value);
    }
}

// --- The home profile and its generations. ---

fn profiles_root() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state"))
        })?;
    let candidate = base.join("nix/profiles");
    candidate.is_dir().then_some(candidate)
}

/// `${XDG_STATE_HOME:-~/.local/state}/nix/profiles/home-manager` if that directory exists,
/// else `/nix/var/nix/profiles/per-user/$USER/home-manager`.
fn home_profile() -> PathBuf {
    if let Some(root) = profiles_root() {
        return root.join("home-manager");
    }
    let user = std::env::var("USER").unwrap_or_default();
    PathBuf::from("/nix/var/nix/profiles/per-user")
        .join(user)
        .join("home-manager")
}

fn resolve_link(link: &Path, target: PathBuf) -> PathBuf {
    if target.is_absolute() {
        target
    } else {
        link.parent().unwrap_or(Path::new(".")).join(target)
    }
}

/// Follows the profile's full link chain (`profile -> home-manager-<N>-link -> generation`),
/// not just the first hop, so the result is the actual store path rather than the link's own
/// name.
fn current_toplevel(profile: &Path) -> Option<String> {
    let mut current = resolve_link(profile, fs::read_link(profile).ok()?);
    for _ in 0..20 {
        match fs::read_link(&current) {
            Ok(target) => current = resolve_link(&current, target),
            Err(_) => return Some(current.display().to_string()),
        }
    }
    None
}

fn generation_links(profile: &Path) -> Vec<(u32, PathBuf)> {
    let Some(parent) = profile.parent() else {
        return Vec::new();
    };
    let Some(name) = profile.file_name().and_then(|n| n.to_str()) else {
        return Vec::new();
    };
    let prefix = format!("{name}-");
    let Ok(entries) = fs::read_dir(parent) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let file_name = entry.file_name();
            let file_name = file_name.to_str()?;
            let number = file_name.strip_prefix(&prefix)?.strip_suffix("-link")?;
            Some((number.parse::<u32>().ok()?, entry.path()))
        })
        .collect()
}

/// List `<profile>-<N>-link` next to the profile and read each link. No Nix call and no root.
fn generation_set(profile: &Path, protected: Vec<String>) -> GenerationSet {
    let generations = generation_links(profile)
        .into_iter()
        .filter_map(|(number, link)| {
            let target = fs::read_link(&link).ok()?;
            Some(Generation {
                number,
                toplevel: resolve_link(&link, target).display().to_string(),
                created: None,
            })
        })
        .collect();
    GenerationSet {
        generations,
        protected,
    }
}

/// Protected: the profile generation, `toplevel` in `<state>/home/rollback.json`.
fn protected_toplevels(state_dir: &Path, profile: &Path) -> Vec<String> {
    let mut protected: Vec<String> = current_toplevel(profile).into_iter().collect();
    protected.extend(rollback_toplevel(state_dir));
    protected
}

// --- Shared process plumbing. ---

fn current_uid() -> u32 {
    rustix::process::getuid().as_raw()
}

fn collect_output(result: &std::io::Result<std::process::Output>) -> String {
    match result {
        Ok(output) => format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
        Err(error) => error.to_string(),
    }
}

fn tail_lines(text: &str, max: usize) -> Vec<String> {
    let lines: Vec<String> = text.lines().map(str::to_string).collect();
    let start = lines.len().saturating_sub(max);
    lines[start..].to_vec()
}

fn succeeded(result: &std::io::Result<std::process::Output>) -> bool {
    matches!(result, Ok(output) if output.status.success())
}

fn finish_failed(
    state_dir: &Path,
    report: &mut ActivationReport,
    result: &std::io::Result<std::process::Output>,
) {
    let log = collect_output(result);
    report.state = ActivationState::Finished;
    report.outcome = Some(ActivationOutcome::Failed);
    report.exit_code = result.as_ref().ok().and_then(|output| output.status.code());
    report.message = Some(match result {
        Ok(output) => format!(
            "failed with exit code {}",
            output.status.code().unwrap_or(-1)
        ),
        Err(error) => error.to_string(),
    });
    report.log = tail_lines(&log, 60);
    report.failed_units = parse_failed_units(&log);
    write_report(state_dir, report);
}

fn finish_switched(
    state_dir: &Path,
    report: &mut ActivationReport,
    result: &std::io::Result<std::process::Output>,
) {
    let log = collect_output(result);
    report.state = ActivationState::Finished;
    report.outcome = Some(ActivationOutcome::Switched);
    report.exit_code = Some(0);
    report.message = None;
    report.log = tail_lines(&log, 60);
    report.failed_units = parse_failed_units(&log);
    write_report(state_dir, report);
    mark_settled(state_dir, true);
}

fn run_activate_script(generation: &str) -> std::io::Result<std::process::Output> {
    Command::new(Path::new(generation).join("activate"))
        .arg("--driver-version")
        .arg("1")
        .output()
}

// --- Activate. ---

fn run_activate(state_dir: &Path, operation_id: String, generation: String) -> ExitCode {
    let profile = home_profile();
    let previous = current_toplevel(&profile);
    // An inherited unsettled record means an earlier, not yet settled, operation already
    // changed the profile; that stays true for this operation even if it fails before running
    // anything itself.
    let inherited_unsettled =
        match start_rollback_record(state_dir, &operation_id, previous.as_deref(), &generation) {
            Ok(inherited_unsettled) => inherited_unsettled,
            Err(error) => {
                let report = ActivationReport {
                    operation_id,
                    uid: current_uid(),
                    kind: ActivationKind::Activate,
                    state: ActivationState::Finished,
                    outcome: Some(ActivationOutcome::Failed),
                    exit_code: None,
                    toplevel: generation,
                    previous_toplevel: previous,
                    profile_changed: false,
                    message: Some(format!("Could not record the rollback target: {error}")),
                    failed_units: Vec::new(),
                    log: Vec::new(),
                    removed: 0,
                    freed: None,
                };
                write_report(state_dir, &report);
                return ExitCode::FAILURE;
            }
        };

    let mut report = ActivationReport {
        operation_id: operation_id.clone(),
        uid: current_uid(),
        kind: ActivationKind::Activate,
        state: ActivationState::Running,
        outcome: None,
        exit_code: None,
        toplevel: generation.clone(),
        previous_toplevel: previous,
        profile_changed: inherited_unsettled,
        message: Some("Activating".to_string()),
        failed_units: Vec::new(),
        log: Vec::new(),
        removed: 0,
        freed: None,
    };
    write_report(state_dir, &report);

    let set_result = Command::new("nix-env")
        .arg("--profile")
        .arg(&profile)
        .arg("--set")
        .arg(&generation)
        .output();
    if !succeeded(&set_result) {
        finish_failed(state_dir, &mut report, &set_result);
        return ExitCode::FAILURE;
    }
    report.profile_changed = true;
    // On disk before the activation script runs: a kill between here and the next write must
    // not look like nothing happened.
    write_report(state_dir, &report);

    let activate_result = run_activate_script(&generation);
    if succeeded(&activate_result) {
        finish_switched(state_dir, &mut report, &activate_result);
        ExitCode::SUCCESS
    } else {
        finish_failed(state_dir, &mut report, &activate_result);
        ExitCode::FAILURE
    }
}

// --- Roll back. ---

fn run_roll_back(state_dir: &Path, operation_id: String, failed_operation_id: String) -> ExitCode {
    let profile = home_profile();
    let Some(toplevel) = roll_back_target(state_dir, &profile, &failed_operation_id) else {
        let report = ActivationReport {
            operation_id,
            uid: current_uid(),
            kind: ActivationKind::RollBack,
            state: ActivationState::Finished,
            outcome: Some(ActivationOutcome::Failed),
            exit_code: None,
            toplevel: String::new(),
            previous_toplevel: current_toplevel(&profile),
            profile_changed: false,
            message: Some("No rollback is available.".to_string()),
            failed_units: Vec::new(),
            log: Vec::new(),
            removed: 0,
            freed: None,
        };
        write_report(state_dir, &report);
        return ExitCode::FAILURE;
    };

    let mut report = ActivationReport {
        operation_id,
        uid: current_uid(),
        kind: ActivationKind::RollBack,
        state: ActivationState::Running,
        outcome: None,
        exit_code: None,
        toplevel: toplevel.clone(),
        previous_toplevel: current_toplevel(&profile),
        profile_changed: false,
        message: Some("Rolling back".to_string()),
        failed_units: Vec::new(),
        log: Vec::new(),
        removed: 0,
        freed: None,
    };
    write_report(state_dir, &report);

    let set_result = Command::new("nix-env")
        .arg("--profile")
        .arg(&profile)
        .arg("--set")
        .arg(&toplevel)
        .output();
    if !succeeded(&set_result) {
        finish_failed(state_dir, &mut report, &set_result);
        return ExitCode::FAILURE;
    }
    report.profile_changed = true;
    write_report(state_dir, &report);

    let activate_result = run_activate_script(&toplevel);
    if succeeded(&activate_result) {
        finish_switched(state_dir, &mut report, &activate_result);
        ExitCode::SUCCESS
    } else {
        finish_failed(state_dir, &mut report, &activate_result);
        ExitCode::FAILURE
    }
}

// --- Clean: steps 1, 2, 4 and 5 (no boot menu refresh without root). ---

fn starting_report(operation_id: String, toplevel: String) -> ActivationReport {
    ActivationReport {
        operation_id,
        uid: current_uid(),
        kind: ActivationKind::Clean,
        state: ActivationState::Running,
        outcome: None,
        exit_code: None,
        toplevel,
        previous_toplevel: None,
        profile_changed: false,
        message: Some("Removing old generations".to_string()),
        failed_units: Vec::new(),
        log: Vec::new(),
        removed: 0,
        freed: None,
    }
}

fn restore_links(profile: &Path, removed: &[(u32, String)]) {
    let (Some(parent), Some(name)) = (
        profile.parent(),
        profile.file_name().and_then(|n| n.to_str()),
    ) else {
        return;
    };
    for (number, toplevel) in removed {
        let link = parent.join(format!("{name}-{number}-link"));
        if link.exists() {
            continue;
        }
        let valid = Command::new("nix-store")
            .arg("--check-validity")
            .arg(toplevel)
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        if valid {
            let _ = std::os::unix::fs::symlink(toplevel, &link);
        }
    }
}

fn parse_freed(output: &str) -> Option<String> {
    const MARKER: &str = "store paths deleted, ";
    for line in output.lines() {
        if let Some(index) = line.find(MARKER) {
            let after = &line[index + MARKER.len()..];
            let freed = after.trim_end_matches(['.', ' ', '\r']);
            if let Some(freed) = freed.strip_suffix("freed") {
                return Some(freed.trim().to_string());
            }
        }
    }
    None
}

fn run_clean(state_dir: &Path, operation_id: String, keep: u32) -> ExitCode {
    let keep = keep.clamp(MIN_KEEP, MAX_KEEP);
    let profile = home_profile();
    let set = generation_set(&profile, protected_toplevels(state_dir, &profile));
    let removable = set.removable(keep);

    let mut report = starting_report(operation_id, current_toplevel(&profile).unwrap_or_default());
    write_report(state_dir, &report);

    if removable.is_empty() {
        report.state = ActivationState::Finished;
        report.outcome = Some(ActivationOutcome::Cleaned);
        report.message = None;
        write_report(state_dir, &report);
        return ExitCode::SUCCESS;
    }

    let removed_targets: Vec<(u32, String)> = removable
        .iter()
        .filter_map(|number| {
            set.generations
                .iter()
                .find(|generation| generation.number == *number)
                .map(|generation| (*number, generation.toplevel.clone()))
        })
        .collect();

    let delete_args: Vec<String> = removable.iter().map(u32::to_string).collect();
    let delete_result = Command::new("nix-env")
        .arg("--profile")
        .arg(&profile)
        .arg("--delete-generations")
        .args(&delete_args)
        .output();
    if !succeeded(&delete_result) {
        restore_links(&profile, &removed_targets);
        report.state = ActivationState::Finished;
        report.outcome = Some(ActivationOutcome::Failed);
        report.message = Some("No generations were removed.".to_string());
        let log = collect_output(&delete_result);
        report.log = tail_lines(&log, 60);
        write_report(state_dir, &report);
        return ExitCode::FAILURE;
    }

    report.removed = removed_targets.len() as u32;
    report.message = Some("Deleting unused packages".to_string());
    write_report(state_dir, &report);

    let gc_result = Command::new("nix-store").arg("--gc").output();
    report.state = ActivationState::Finished;
    report.outcome = Some(ActivationOutcome::Cleaned);
    match &gc_result {
        Ok(output) if output.status.success() => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            report.freed = parse_freed(&stdout);
            report.message = None;
        }
        _ => {
            report.message = Some(format!(
                "{} generations were removed, but unused packages could not be deleted.",
                removed_targets.len()
            ));
            let log = collect_output(&gc_result);
            report.log = tail_lines(&log, 60);
        }
    }
    write_report(state_dir, &report);
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    fn sample_report(state: ActivationState) -> ActivationReport {
        ActivationReport {
            operation_id: "0".repeat(32),
            uid: 1000,
            kind: ActivationKind::Activate,
            state,
            outcome: None,
            exit_code: None,
            toplevel: "/nix/store/aaaa-gen".to_string(),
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
    fn resolve_stale_report_marks_a_running_report_failed_when_the_unit_is_gone() {
        let resolved = resolve_stale_report(sample_report(ActivationState::Running), true);
        assert_eq!(resolved.state, ActivationState::Finished);
        assert_eq!(resolved.outcome, Some(ActivationOutcome::Failed));
        assert!(resolved.message.is_some());
    }

    #[test]
    fn resolve_stale_report_leaves_a_running_report_alone_when_the_unit_is_still_there() {
        let report = sample_report(ActivationState::Running);
        let resolved = resolve_stale_report(report.clone(), false);
        assert_eq!(resolved, report);
    }

    #[test]
    fn resolve_stale_report_leaves_an_already_finished_report_alone() {
        let mut report = sample_report(ActivationState::Finished);
        report.outcome = Some(ActivationOutcome::Switched);
        let resolved = resolve_stale_report(report.clone(), true);
        assert_eq!(resolved, report);
    }

    #[test]
    fn current_toplevel_follows_the_profile_link_and_the_generation_link() {
        let dir = tempfile::tempdir().unwrap();
        let generation = dir.path().join("generation");
        fs::create_dir(&generation).unwrap();
        let link = dir.path().join("home-manager-1-link");
        symlink(&generation, &link).unwrap();
        let profile = dir.path().join("home-manager");
        symlink(&link, &profile).unwrap();

        assert_eq!(
            current_toplevel(&profile),
            Some(generation.display().to_string())
        );
    }

    #[test]
    fn current_toplevel_is_none_without_a_profile() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(current_toplevel(&dir.path().join("home-manager")), None);
    }
}
