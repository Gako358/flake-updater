//! The `run activate|roll-back|clean` runner: the process started by
//! `systemd-run` under the fixed activation unit. All external paths are
//! parameters on [`Tools`] so tests can point them at a fake store, fake
//! `nix-env`/`nix-store` and a fake switch script. The real binary only ever
//! builds a [`Tools`] through [`Tools::real`], which is not reachable from
//! the command line, the environment or D-Bus.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use flake_updater_contracts::activation::{
    ActivationKind, ActivationOutcome, ActivationReport, ActivationState, parse_failed_units,
};
use flake_updater_contracts::generations::{Generation, GenerationSet, MAX_KEEP, MIN_KEEP};

use crate::validate::{self, Rejected};

pub(crate) const PENDING_GCROOT: &str = "flake-updater-pending";
pub(crate) const ROLLBACK_GCROOT: &str = "flake-updater-rollback";
const MSG_ANOTHER_UPDATE: &str = "Another update is already running.";

#[derive(Debug, Clone)]
pub(crate) struct Tools {
    pub(crate) nix_env: PathBuf,
    pub(crate) nix_store: PathBuf,
    pub(crate) run_dir: PathBuf,
    /// Where the rollback record is kept: `/var/lib/flake-updater` in
    /// production, so it survives a reboot (unlike `run_dir`, which is
    /// `/run` and does not).
    pub(crate) state_dir: PathBuf,
    pub(crate) gcroots_dir: PathBuf,
    pub(crate) system_profile: PathBuf,
    pub(crate) current_system_link: PathBuf,
    pub(crate) booted_system_link: PathBuf,
    pub(crate) current_system_file: PathBuf,
    /// Always 0 in production. A fake store in a test sandbox cannot be
    /// chowned to root, so tests inject the test process's own uid here;
    /// this is a Rust parameter only, never reachable from the command
    /// line, the environment or D-Bus.
    pub(crate) required_owner: u32,
    /// Always `/nix/store/` in production. Tests point this at a fake
    /// store under a tempdir, since nothing can be created under the real
    /// `/nix/store`; also a Rust parameter only.
    pub(crate) store_prefix: String,
    /// How often `clean`'s garbage-collection step may update its running
    /// count. Always [`GC_PROGRESS_INTERVAL`] in production; tests use a
    /// much shorter interval so a progress update is observable without a
    /// multi-second test.
    pub(crate) gc_progress_interval: Duration,
}

impl Tools {
    pub(crate) fn real() -> Self {
        Tools {
            nix_env: PathBuf::from("nix-env"),
            nix_store: PathBuf::from("nix-store"),
            run_dir: PathBuf::from("/run/flake-updater-helper"),
            state_dir: PathBuf::from("/var/lib/flake-updater"),
            gcroots_dir: PathBuf::from("/nix/var/nix/gcroots"),
            system_profile: PathBuf::from("/nix/var/nix/profiles/system"),
            current_system_link: PathBuf::from("/run/current-system"),
            booted_system_link: PathBuf::from("/run/booted-system"),
            store_prefix: validate::STORE_PREFIX.to_string(),
            current_system_file: PathBuf::from("/run/current-system/system"),
            required_owner: 0,
            gc_progress_interval: GC_PROGRESS_INTERVAL,
        }
    }
}

pub(crate) struct RollbackRecord {
    pub(crate) operation_id: String,
    pub(crate) uid: u32,
    pub(crate) toplevel: String,
    pub(crate) settled: bool,
    /// Systems installed since `toplevel` was recorded. Empty means
    /// unknown, not "none": a record read from an older format without
    /// this field is treated the same as one that is always safe to
    /// continue or roll back. See [`can_continue`] and [`can_roll_back`].
    pub(crate) attempted: Vec<String>,
}

pub(crate) fn activate(
    tools: &Tools,
    operation_id: &str,
    uid: u32,
    toplevel: &str,
) -> ActivationReport {
    activate_impl(tools, operation_id, uid, toplevel, false)
}

/// Like [`activate`], but always finishes in `boot` mode, so the new
/// system only becomes the boot default and is never switched into live.
/// `check` still runs first, to detect lock contention.
pub(crate) fn activate_at_boot(
    tools: &Tools,
    operation_id: &str,
    uid: u32,
    toplevel: &str,
) -> ActivationReport {
    activate_impl(tools, operation_id, uid, toplevel, true)
}

fn activate_impl(
    tools: &Tools,
    operation_id: &str,
    uid: u32,
    toplevel: &str,
    force_boot: bool,
) -> ActivationReport {
    cleanup_old_reports(tools, operation_id);
    let mut report = base_report(
        operation_id,
        uid,
        ActivationKind::Activate,
        toplevel.to_string(),
    );
    let _ = write_report(tools, &report);

    if let Err(error) = pin(tools, PENDING_GCROOT, toplevel) {
        return finalize(
            tools,
            report,
            ActivationOutcome::Failed,
            Some(format!("Could not pin the store path: {error}")),
            None,
            "",
        );
    }
    if let Err(Rejected(reason)) = validate::check_toplevel(
        toplevel,
        &tools.current_system_file,
        tools.required_owner,
        &tools.store_prefix,
    ) {
        return finalize(
            tools,
            report,
            ActivationOutcome::Failed,
            Some(format!(
                "The system to install is no longer valid: {reason}"
            )),
            None,
            "",
        );
    }
    if let Err(error) = check_validity(tools, toplevel) {
        return finalize(
            tools,
            report,
            ActivationOutcome::Failed,
            Some(format!("The system to install is no longer valid: {error}")),
            None,
            "",
        );
    }

    let (check_code, check_output) = run_switch(toplevel, "check");
    if check_output.contains("Could not acquire lock") {
        return finalize(
            tools,
            report,
            ActivationOutcome::Failed,
            Some(MSG_ANOTHER_UPDATE.to_string()),
            check_code,
            &check_output,
        );
    }
    let mode = if force_boot {
        "boot"
    } else if check_code == Some(0) {
        "switch"
    } else {
        "boot"
    };

    let (previous_toplevel, already_diverged) =
        match record_rollback(tools, operation_id, uid, toplevel) {
            Ok(result) => result,
            Err(error) => {
                return finalize(
                    tools,
                    report,
                    ActivationOutcome::Failed,
                    Some(format!("Could not record the rollback target: {error}")),
                    None,
                    "",
                );
            }
        };
    report.previous_toplevel = Some(previous_toplevel);
    // An unsettled record already existed: the system already differs from
    // the last working one, whatever happens to this attempt's own switch.
    // Written to disk right away, so a kill before the switch even starts
    // still leaves a report that offers Roll back instead of "Nothing was
    // changed."
    report.profile_changed = already_diverged;
    let _ = write_report(tools, &report);
    report.message = Some("Activating".to_string());
    let _ = write_report(tools, &report);

    if let Err(error) = set_profile(tools, toplevel) {
        return finalize(
            tools,
            report,
            ActivationOutcome::Failed,
            Some(format!("Could not set the profile: {error}")),
            None,
            "",
        );
    }
    // Written to disk before the switch starts: a kill during the long
    // switch step must not leave a report that still says nothing changed.
    report.profile_changed = true;
    let _ = write_report(tools, &report);

    let (exit_code, output) = run_switch(toplevel, mode);
    let _ = write_log_file(tools, operation_id, &output);
    let outcome = outcome_for(exit_code, mode);
    settle_rollback(tools, operation_id, outcome != ActivationOutcome::Failed);
    finalize(
        tools,
        report,
        outcome,
        failure_message(outcome, exit_code),
        exit_code,
        &output,
    )
}

pub(crate) fn roll_back(tools: &Tools, operation_id: &str, uid: u32) -> ActivationReport {
    let mut report = base_report(operation_id, uid, ActivationKind::RollBack, String::new());
    let _ = write_report(tools, &report);

    let Some(record) = load_rollback(tools) else {
        return finalize(
            tools,
            report,
            ActivationOutcome::Failed,
            Some("No rollback record was found.".to_string()),
            None,
            "",
        );
    };
    if record.uid != uid {
        return finalize(
            tools,
            report,
            ActivationOutcome::Failed,
            Some("The rollback record does not match.".to_string()),
            None,
            "",
        );
    }
    if !can_roll_back(tools, &record) {
        return finalize(
            tools,
            report,
            ActivationOutcome::Failed,
            Some("The system was changed in another way.".to_string()),
            None,
            "",
        );
    }

    report.toplevel = record.toplevel.clone();
    report.message = Some("Rolling back".to_string());
    let _ = write_report(tools, &report);

    if let Err(Rejected(reason)) = validate::check_toplevel(
        &record.toplevel,
        &tools.current_system_file,
        tools.required_owner,
        &tools.store_prefix,
    ) {
        return finalize(
            tools,
            report,
            ActivationOutcome::Failed,
            Some(format!("The previous system is no longer valid: {reason}")),
            None,
            "",
        );
    }
    if let Err(error) = check_validity(tools, &record.toplevel) {
        return finalize(
            tools,
            report,
            ActivationOutcome::Failed,
            Some(format!("The previous system is no longer valid: {error}")),
            None,
            "",
        );
    }

    if let Err(error) = set_profile(tools, &record.toplevel) {
        return finalize(
            tools,
            report,
            ActivationOutcome::Failed,
            Some(format!("Could not set the profile: {error}")),
            None,
            "",
        );
    }
    report.profile_changed = true;

    let (check_code, check_output) = run_switch(&record.toplevel, "check");
    if check_output.contains("Could not acquire lock") {
        return finalize(
            tools,
            report,
            ActivationOutcome::Failed,
            Some(MSG_ANOTHER_UPDATE.to_string()),
            check_code,
            &check_output,
        );
    }
    let mode = if check_code == Some(0) {
        "switch"
    } else {
        "boot"
    };

    let (exit_code, output) = run_switch(&record.toplevel, mode);
    let _ = write_log_file(tools, operation_id, &output);
    let outcome = outcome_for(exit_code, mode);
    // Unlike activate, a roll-back attempt's own id never replaces the
    // record's `operation_id`: that field keeps identifying the failed
    // activation it rolls back from, so a retried roll-back (a fresh
    // operation_id, the same failed_operation_id) still matches it.
    set_rollback_settled(tools, outcome != ActivationOutcome::Failed);
    finalize(
        tools,
        report,
        outcome,
        failure_message(outcome, exit_code),
        exit_code,
        &output,
    )
}

pub(crate) fn clean(
    tools: &Tools,
    operation_id: &str,
    uid: u32,
    keep: u32,
    approved: &[u32],
) -> ActivationReport {
    let keep = keep.clamp(MIN_KEEP, MAX_KEEP);
    let mut report = base_report(operation_id, uid, ActivationKind::Clean, String::new());
    report.toplevel = current_toplevel(tools).unwrap_or_default();
    report.message = Some("Removing old generations".to_string());
    let _ = write_report(tools, &report);

    let set = match read_generation_set(tools) {
        Ok(set) => set,
        Err(error) => {
            return finalize(
                tools,
                report,
                ActivationOutcome::Failed,
                Some(format!("Could not read the generations: {error}")),
                None,
                "",
            );
        }
    };

    let approved_set: HashSet<u32> = approved.iter().copied().collect();
    let to_remove: Vec<u32> = set
        .removable(keep)
        .into_iter()
        .filter(|number| approved_set.contains(number))
        .collect();

    if to_remove.is_empty() {
        return finalize(tools, report, ActivationOutcome::Cleaned, None, None, "");
    }

    let remembered: Vec<(u32, String)> = to_remove
        .iter()
        .filter_map(|number| {
            set.generations
                .iter()
                .find(|generation| generation.number == *number)
                .map(|generation| (*number, generation.toplevel.clone()))
        })
        .collect();

    if let Err(error) = delete_generations(tools, &to_remove) {
        restore_links(tools, &remembered);
        return finalize(
            tools,
            report,
            ActivationOutcome::Failed,
            Some("No generations were removed.".to_string()),
            None,
            &error,
        );
    }

    report.message = Some("Refreshing the boot menu".to_string());
    let _ = write_report(tools, &report);

    let Some(current) = current_toplevel(tools) else {
        restore_links(tools, &remembered);
        return finalize(
            tools,
            report,
            ActivationOutcome::Failed,
            Some("The boot menu could not be refreshed. No generations were removed.".to_string()),
            None,
            "",
        );
    };
    if validate::check_toplevel(
        &current,
        &tools.current_system_file,
        tools.required_owner,
        &tools.store_prefix,
    )
    .is_err()
    {
        restore_links(tools, &remembered);
        return finalize(
            tools,
            report,
            ActivationOutcome::Failed,
            Some("The boot menu could not be refreshed. No generations were removed.".to_string()),
            None,
            "",
        );
    }

    let (boot_code, boot_output) = run_switch(&current, "boot");
    let _ = write_log_file(tools, operation_id, &boot_output);
    if boot_output.contains("Could not acquire lock") {
        restore_links(tools, &remembered);
        return finalize(
            tools,
            report,
            ActivationOutcome::Failed,
            Some("Another update is already running. No generations were removed.".to_string()),
            boot_code,
            &boot_output,
        );
    }
    if boot_code != Some(0) {
        restore_links(tools, &remembered);
        return finalize(
            tools,
            report,
            ActivationOutcome::Failed,
            Some("The boot menu could not be refreshed. No generations were removed.".to_string()),
            boot_code,
            &boot_output,
        );
    }

    report.message = Some("Deleting unused packages".to_string());
    let _ = write_report(tools, &report);
    let removed = remembered.len() as u32;
    match run_gc(tools, &report) {
        Ok(freed) => {
            report.removed = removed;
            report.freed = freed;
            finalize(tools, report, ActivationOutcome::Cleaned, None, None, "")
        }
        Err(error) => {
            report.removed = removed;
            finalize(
                tools,
                report,
                ActivationOutcome::Failed,
                Some(gc_failed_message(removed)),
                None,
                &error,
            )
        }
    }
}

fn gc_failed_message(removed: u32) -> String {
    if removed == 1 {
        "1 generation was removed, but unused packages could not be deleted.".to_string()
    } else {
        format!("{removed} generations were removed, but unused packages could not be deleted.")
    }
}

fn base_report(
    operation_id: &str,
    uid: u32,
    kind: ActivationKind,
    toplevel: String,
) -> ActivationReport {
    ActivationReport {
        operation_id: operation_id.to_string(),
        uid,
        kind,
        state: ActivationState::Running,
        outcome: None,
        exit_code: None,
        toplevel,
        previous_toplevel: None,
        profile_changed: false,
        message: Some("Starting".to_string()),
        failed_units: Vec::new(),
        log: Vec::new(),
        removed: 0,
        freed: None,
    }
}

fn finalize(
    tools: &Tools,
    mut report: ActivationReport,
    outcome: ActivationOutcome,
    message: Option<String>,
    exit_code: Option<i32>,
    raw_log: &str,
) -> ActivationReport {
    report.state = ActivationState::Finished;
    report.outcome = Some(outcome);
    report.message = message;
    report.exit_code = exit_code;
    if !raw_log.is_empty() {
        report.failed_units = parse_failed_units(raw_log);
        report.log = truncate_log(raw_log);
    }
    unpin(tools, PENDING_GCROOT);
    let _ = write_report(tools, &report);
    report
}

fn outcome_for(exit_code: Option<i32>, mode: &str) -> ActivationOutcome {
    match (exit_code, mode) {
        (Some(0), "switch") => ActivationOutcome::Switched,
        (Some(0), _) => ActivationOutcome::NextBoot,
        (Some(4), "switch") => ActivationOutcome::SwitchedWithFailures,
        (Some(100), _) => ActivationOutcome::NextBoot,
        _ => ActivationOutcome::Failed,
    }
}

fn failure_message(outcome: ActivationOutcome, exit_code: Option<i32>) -> Option<String> {
    (outcome == ActivationOutcome::Failed)
        .then(|| format!("switch-to-configuration exited with status {exit_code:?}."))
}

fn truncate_log(full: &str) -> Vec<String> {
    let lines: Vec<&str> = full.lines().collect();
    let start = lines.len().saturating_sub(60);
    lines[start..]
        .iter()
        .map(|line| line.chars().take(500).collect())
        .collect()
}

fn clean_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(program);
    cmd.env_clear();
    if let Ok(path) = std::env::var("PATH") {
        cmd.env("PATH", path);
    }
    cmd.stdin(Stdio::null());
    cmd
}

fn run_captured(mut cmd: Command) -> (Option<i32>, String) {
    match cmd.output() {
        Ok(output) => {
            let mut combined = String::from_utf8_lossy(&output.stdout).into_owned();
            combined.push_str(&String::from_utf8_lossy(&output.stderr));
            (output.status.code(), combined)
        }
        Err(error) => (None, error.to_string()),
    }
}

fn run_switch(toplevel: &str, mode: &str) -> (Option<i32>, String) {
    let mut cmd = clean_command(Path::new(toplevel).join("bin/switch-to-configuration"));
    cmd.arg(mode);
    cmd.env("NIXOS_INSTALL_BOOTLOADER", "0");
    run_captured(cmd)
}

fn set_profile(tools: &Tools, toplevel: &str) -> Result<(), String> {
    let mut cmd = clean_command(&tools.nix_env);
    cmd.arg("-p")
        .arg(&tools.system_profile)
        .arg("--set")
        .arg(toplevel);
    let (code, output) = run_captured(cmd);
    command_result(code, output, "nix-env")
}

fn delete_generations(tools: &Tools, numbers: &[u32]) -> Result<(), String> {
    let mut cmd = clean_command(&tools.nix_env);
    cmd.arg("-p")
        .arg(&tools.system_profile)
        .arg("--delete-generations");
    for number in numbers {
        cmd.arg(number.to_string());
    }
    let (code, output) = run_captured(cmd);
    command_result(code, output, "nix-env")
}

fn check_validity(tools: &Tools, path: &str) -> Result<(), String> {
    let mut cmd = clean_command(&tools.nix_store);
    cmd.arg("--check-validity").arg(path);
    let (code, output) = run_captured(cmd);
    command_result(code, output, "nix-store --check-validity")
}

const GC_PROGRESS_INTERVAL: Duration = Duration::from_secs(2);

/// Runs `nix-store --gc`, updating `report`'s message with a running count
/// of "deleting '...'" lines at most every [`GC_PROGRESS_INTERVAL`]. Both
/// stdout and stderr are read on their own threads so that neither pipe can
/// fill up and block the child while the other is read.
fn run_gc(tools: &Tools, report: &ActivationReport) -> Result<Option<String>, String> {
    let mut cmd = clean_command(&tools.nix_store);
    cmd.arg("--gc");
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|error| error.to_string())?;
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");

    let deleted = Arc::new(AtomicU32::new(0));
    let output = Arc::new(Mutex::new(String::new()));
    let stdout_handle = spawn_gc_reader(stdout, deleted.clone(), output.clone());
    let stderr_handle = spawn_gc_reader(stderr, deleted.clone(), output.clone());

    let mut progress = report.clone();
    let mut last_update = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                let combined = output.lock().expect("lock poisoned").clone();
                return command_result(status.code(), combined.clone(), "nix-store --gc")
                    .map(|()| parse_freed(&combined));
            }
            Ok(None) => {}
            Err(error) => return Err(error.to_string()),
        }
        if last_update.elapsed() >= tools.gc_progress_interval {
            let count = deleted.load(Ordering::Relaxed);
            progress.message = Some(format!(
                "Deleting unused packages ({} so far)",
                format_with_commas(count)
            ));
            let _ = write_report(tools, &progress);
            last_update = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn spawn_gc_reader<R>(
    stream: R,
    deleted: Arc<AtomicU32>,
    output: Arc<Mutex<String>>,
) -> JoinHandle<()>
where
    R: std::io::Read + Send + 'static,
{
    std::thread::spawn(move || {
        for line in BufReader::new(stream).lines().map_while(Result::ok) {
            if line.starts_with("deleting '") {
                deleted.fetch_add(1, Ordering::Relaxed);
            }
            let mut buffer = output.lock().expect("lock poisoned");
            buffer.push_str(&line);
            buffer.push('\n');
        }
    })
}

fn format_with_commas(value: u32) -> String {
    let digits = value.to_string();
    let mut grouped = String::new();
    for (index, digit) in digits.chars().rev().enumerate() {
        if index != 0 && index % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped.chars().rev().collect()
}

fn command_result(code: Option<i32>, output: String, label: &str) -> Result<(), String> {
    if code == Some(0) {
        Ok(())
    } else if output.trim().is_empty() {
        Err(format!("{label} exited with status {code:?}"))
    } else {
        Err(output.trim().to_string())
    }
}

fn parse_freed(output: &str) -> Option<String> {
    output.lines().rev().find_map(|line| {
        let line = line.trim();
        if !line.contains("freed") {
            return None;
        }
        let after = line
            .rsplit_once(',')
            .map_or(line, |(_, after)| after.trim());
        let after = after.strip_suffix("freed").unwrap_or(after).trim();
        Some(after.to_string())
    })
}

fn write_log_file(tools: &Tools, operation_id: &str, content: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(&tools.run_dir)?;
    std::fs::write(tools.run_dir.join(format!("{operation_id}.log")), content)
}

fn report_path(tools: &Tools, operation_id: &str) -> PathBuf {
    tools.run_dir.join(format!("{operation_id}.json"))
}

pub(crate) fn write_report(tools: &Tools, report: &ActivationReport) -> std::io::Result<()> {
    std::fs::create_dir_all(&tools.run_dir)?;
    let text = serde_json::to_string(report).expect("an ActivationReport always serializes");
    let final_path = report_path(tools, &report.operation_id);
    let tmp = final_path.with_extension("json.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, &final_path)
}

pub(crate) fn read_report(tools: &Tools, operation_id: &str) -> Option<ActivationReport> {
    let text = std::fs::read_to_string(report_path(tools, operation_id)).ok()?;
    serde_json::from_str(&text).ok()
}

/// A new activate deletes files of older operations, keeping only
/// `rollback.json` and the current operation's own files.
fn cleanup_old_reports(tools: &Tools, current_operation_id: &str) {
    let Ok(entries) = std::fs::read_dir(&tools.run_dir) else {
        return;
    };
    let keep_prefix = format!("{current_operation_id}.");
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name == "rollback.json" || name.starts_with(&keep_prefix) {
            continue;
        }
        if name.ends_with(".json") || name.ends_with(".log") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn rollback_path(tools: &Tools) -> PathBuf {
    tools.state_dir.join("rollback.json")
}

/// The record written by a helper from before `state_dir` existed. Read
/// only, as a fallback: the update that installs this version is itself
/// recorded there by the old helper, so it must still be found once.
fn legacy_rollback_path(tools: &Tools) -> PathBuf {
    tools.run_dir.join("rollback.json")
}

fn parse_rollback(text: &str) -> Option<RollbackRecord> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    Some(RollbackRecord {
        operation_id: value.get("operation_id")?.as_str()?.to_string(),
        uid: value.get("uid")?.as_u64()?.try_into().ok()?,
        toplevel: value.get("toplevel")?.as_str()?.to_string(),
        settled: value.get("settled")?.as_bool()?,
        attempted: value
            .get("attempted")
            .and_then(|value| value.as_array())
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(|entry| entry.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
    })
}

pub(crate) fn load_rollback(tools: &Tools) -> Option<RollbackRecord> {
    std::fs::read_to_string(rollback_path(tools))
        .ok()
        .and_then(|text| parse_rollback(&text))
        .or_else(|| {
            std::fs::read_to_string(legacy_rollback_path(tools))
                .ok()
                .and_then(|text| parse_rollback(&text))
        })
}

/// After `DirBuilder::create` returns (which treats an existing symlink to
/// a directory as success, and leaves an existing directory's mode
/// untouched), confirms `state_dir` is actually a plain directory owned by
/// this process, not something left in its place before the runner's
/// first run, and restores mode 0700 if something else changed it.
fn verify_state_dir(tools: &Tools) -> std::io::Result<()> {
    let metadata = std::fs::symlink_metadata(&tools.state_dir)?;
    if metadata.file_type().is_symlink() {
        return Err(std::io::Error::other(format!(
            "{} is a symlink, refusing to use it",
            tools.state_dir.display()
        )));
    }
    if !metadata.is_dir() {
        return Err(std::io::Error::other(format!(
            "{} is not a directory, refusing to use it",
            tools.state_dir.display()
        )));
    }
    if metadata.uid() != tools.required_owner {
        return Err(std::io::Error::other(format!(
            "{} is not owned by the expected user, refusing to use it",
            tools.state_dir.display()
        )));
    }
    if metadata.permissions().mode() & 0o777 != 0o700 {
        std::fs::set_permissions(&tools.state_dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn write_rollback(tools: &Tools, record: &RollbackRecord) -> std::io::Result<()> {
    std::fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(&tools.state_dir)?;
    verify_state_dir(tools)?;
    let text = serde_json::json!({
        "operation_id": record.operation_id,
        "uid": record.uid,
        "toplevel": record.toplevel,
        "settled": record.settled,
        "attempted": record.attempted,
    })
    .to_string();
    let tmp = tools.state_dir.join("rollback.json.tmp");
    let mut file = std::fs::File::create(&tmp)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    std::fs::rename(&tmp, rollback_path(tools))
}

fn settle_rollback(tools: &Tools, operation_id: &str, settled: bool) {
    if let Some(mut record) = load_rollback(tools)
        && record.operation_id == operation_id
    {
        record.settled = settled;
        let _ = write_rollback(tools, &record);
    }
}

/// Settles the existing rollback record in place, without touching its
/// `operation_id`: see the comment at the `roll_back` call site.
fn set_rollback_settled(tools: &Tools, settled: bool) {
    if let Some(mut record) = load_rollback(tools) {
        record.settled = settled;
        let _ = write_rollback(tools, &record);
    }
}

/// Whether `record` is still safe to continue or roll back to: either no
/// install has been attempted since it was recorded (`attempted` empty,
/// meaning unknown rather than none), the current profile is one of those
/// attempted installs, or the current profile is still the record's own
/// target. If the current profile cannot be resolved at all, nothing is
/// safe.
pub(crate) fn can_roll_back(tools: &Tools, record: &RollbackRecord) -> bool {
    let Some(profile) = current_toplevel(tools) else {
        return false;
    };
    record.attempted.is_empty() || record.attempted.contains(&profile) || profile == record.toplevel
}

/// Whether a not-yet-settled record may be continued for a further
/// install, rather than restarted: narrower than [`can_roll_back`], which
/// also accepts the current profile having drifted back to exactly
/// `record.toplevel`. That coincidence does not make a record's attempted
/// installs any more known, so continuing on it here would wrongly mark
/// this install as having already diverged when nothing has.
fn can_continue(record: &RollbackRecord, profile: &str) -> bool {
    record.attempted.is_empty() || record.attempted.iter().any(|attempt| attempt == profile)
}

/// Continues the existing rollback record for `new_system` when it is not
/// settled and [`can_continue`] still holds for it, keeping its toplevel
/// and adding `new_system` to its attempted installs; otherwise starts a
/// fresh record with the current profile as the toplevel. Pins the
/// toplevel against garbage collection. Returns that toplevel and whether
/// an earlier, still-continued attempt already existed: if so, the system
/// already differs from the last working one, regardless of whether this
/// attempt's own switch succeeds.
fn record_rollback(
    tools: &Tools,
    operation_id: &str,
    uid: u32,
    new_system: &str,
) -> Result<(String, bool), String> {
    let profile =
        current_toplevel(tools).ok_or_else(|| "cannot resolve the current profile".to_string())?;
    let existing =
        load_rollback(tools).filter(|record| !record.settled && can_continue(record, &profile));
    let already_diverged = existing.is_some();
    let (toplevel, mut attempted) = match existing {
        Some(existing) => {
            let mut attempted = existing.attempted;
            if attempted.is_empty() {
                attempted.push(profile.clone());
            }
            (existing.toplevel, attempted)
        }
        None => (profile, Vec::new()),
    };
    attempted.push(new_system.to_string());
    pin(tools, ROLLBACK_GCROOT, &toplevel)?;
    write_rollback(
        tools,
        &RollbackRecord {
            operation_id: operation_id.to_string(),
            uid,
            toplevel: toplevel.clone(),
            settled: false,
            attempted,
        },
    )
    .map_err(|error| error.to_string())?;
    Ok((toplevel, already_diverged))
}

fn current_toplevel(tools: &Tools) -> Option<String> {
    std::fs::canonicalize(&tools.system_profile)
        .ok()
        .and_then(|path| path.to_str().map(str::to_string))
}

fn atomic_symlink(target: &str, link: &Path) -> std::io::Result<()> {
    let file_name = link
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("link");
    let tmp = link.with_file_name(format!("{file_name}.tmp-{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    std::os::unix::fs::symlink(target, &tmp)?;
    std::fs::rename(&tmp, link)
}

fn pin(tools: &Tools, name: &str, target: &str) -> Result<(), String> {
    std::fs::create_dir_all(&tools.gcroots_dir).map_err(|error| error.to_string())?;
    atomic_symlink(target, &tools.gcroots_dir.join(name)).map_err(|error| error.to_string())
}

fn unpin(tools: &Tools, name: &str) {
    let _ = std::fs::remove_file(tools.gcroots_dir.join(name));
}

/// Recreates `system-<N>-link` for a removed generation only when the name
/// is free and the target is still a valid store path.
fn restore_links(tools: &Tools, remembered: &[(u32, String)]) {
    for (number, target) in remembered {
        let link = generation_link_path(&tools.system_profile, *number);
        if std::fs::symlink_metadata(&link).is_ok() {
            continue;
        }
        if check_validity(tools, target).is_err() {
            continue;
        }
        let _ = atomic_symlink(target, &link);
    }
}

fn generation_link_path(profile: &Path, number: u32) -> PathBuf {
    let parent = profile.parent().unwrap_or_else(|| Path::new("/"));
    let file_name = profile
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("system");
    parent.join(format!("{file_name}-{number}-link"))
}

/// Lists `<profile>-<N>-link` siblings and the always-protected toplevels:
/// the profile, the running and booted system, and the rollback target.
/// Fails closed: any of the three mandatory links that cannot be resolved
/// aborts the whole read, since a silently incomplete protected set could
/// let a generation that is actually in use be removed.
pub(crate) fn read_generation_set(tools: &Tools) -> Result<GenerationSet, String> {
    let profile = &tools.system_profile;
    let parent = profile.parent().unwrap_or_else(|| Path::new("/"));
    let file_name = profile
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("system")
        .to_string();
    let prefix = format!("{file_name}-");

    let mut generations = Vec::new();
    if let Ok(entries) = std::fs::read_dir(parent) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let Some(rest) = name.strip_prefix(prefix.as_str()) else {
                continue;
            };
            let Some(number_str) = rest.strip_suffix("-link") else {
                continue;
            };
            let Ok(number) = number_str.parse::<u32>() else {
                continue;
            };
            if let Ok(target) = std::fs::read_link(entry.path())
                && let Some(target) = target.to_str()
            {
                generations.push(Generation {
                    number,
                    toplevel: target.to_string(),
                    created: None,
                });
            }
        }
    }

    let mut protected = Vec::new();
    for link in [
        profile.as_path(),
        tools.current_system_link.as_path(),
        tools.booted_system_link.as_path(),
    ] {
        let target = std::fs::canonicalize(link)
            .map_err(|error| format!("cannot resolve {}: {error}", link.display()))?;
        if let Some(target) = target.to_str() {
            protected.push(target.to_string());
        }
    }
    match std::fs::canonicalize(tools.gcroots_dir.join(ROLLBACK_GCROOT)) {
        Ok(target) => {
            if let Some(target) = target.to_str() {
                protected.push(target.to_string());
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("cannot resolve the rollback target: {error}")),
    }

    Ok(GenerationSet {
        generations,
        protected,
    })
}
