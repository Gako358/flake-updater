mod polkit;
mod runner;
mod service;
mod validate;

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use runner::Tools;
use service::{Helper, should_exit_idle};

fn main() -> std::process::ExitCode {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("serve") if args.next().is_none() => serve_main(),
        Some("run") => run_main(&args.collect::<Vec<_>>()),
        _ => usage(),
    }
}

fn usage() -> std::process::ExitCode {
    eprintln!("usage: flake-updater-helper serve | run activate|activate-boot|roll-back|clean ...");
    std::process::ExitCode::from(2)
}

fn serve_main() -> std::process::ExitCode {
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => return fail(&error),
    };
    match runtime.block_on(serve()) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => fail(&error),
    }
}

async fn serve() -> zbus::Result<()> {
    let last_activity = Arc::new(Mutex::new(Instant::now()));
    let open_dialogs = Arc::new(Mutex::new(HashSet::new()));
    let helper = Helper::new(Tools::real(), last_activity.clone(), open_dialogs.clone());
    let connection = zbus::connection::Builder::system()?
        .name(flake_updater_contracts::names::HELPER_NAME)?
        .serve_at(flake_updater_contracts::names::HELPER_PATH, helper)?
        .build()
        .await?;
    loop {
        tokio::time::sleep(Duration::from_secs(5)).await;
        let dialog_open = !open_dialogs.lock().expect("lock poisoned").is_empty();
        let idle = last_activity.lock().expect("lock poisoned").elapsed();
        if should_exit_idle(dialog_open, idle) {
            break;
        }
    }
    drop(connection);
    Ok(())
}

fn fail(error: &dyn std::fmt::Display) -> std::process::ExitCode {
    eprintln!("flake-updater-helper: {error}");
    std::process::ExitCode::FAILURE
}

/// Only an operation id and a toplevel or keep number are ever accepted
/// here; this runs under the activation unit's own `systemd-run` line, not
/// from a user-reachable command line, environment or D-Bus call.
fn run_main(args: &[String]) -> std::process::ExitCode {
    let tools = Tools::real();
    let report = match args {
        [kind, operation_id, uid, toplevel] if kind == "activate" => {
            let Ok(uid) = uid.parse::<u32>() else {
                return usage();
            };
            runner::activate(&tools, operation_id, uid, toplevel)
        }
        [kind, operation_id, uid, toplevel] if kind == "activate-boot" => {
            let Ok(uid) = uid.parse::<u32>() else {
                return usage();
            };
            runner::activate_at_boot(&tools, operation_id, uid, toplevel)
        }
        [kind, operation_id, uid] if kind == "roll-back" => {
            let Ok(uid) = uid.parse::<u32>() else {
                return usage();
            };
            runner::roll_back(&tools, operation_id, uid)
        }
        [kind, operation_id, uid, keep, numbers] if kind == "clean" => {
            let (Ok(uid), Ok(keep)) = (uid.parse::<u32>(), keep.parse::<u32>()) else {
                return usage();
            };
            let approved: Vec<u32> = numbers.split(',').filter_map(|n| n.parse().ok()).collect();
            runner::clean(&tools, operation_id, uid, keep, &approved)
        }
        _ => return usage(),
    };
    match report.outcome {
        Some(flake_updater_contracts::activation::ActivationOutcome::Failed) => {
            std::process::ExitCode::FAILURE
        }
        _ => std::process::ExitCode::SUCCESS,
    }
}
