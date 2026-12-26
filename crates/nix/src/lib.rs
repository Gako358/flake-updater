#![forbid(unsafe_code)]

use std::io::Read;
use std::time::{Duration, Instant};

use rustix::process::Signal;

mod build;
mod closure;
mod progress;
mod system;

pub use build::{CancelToken, build, check, installable};
pub use closure::closure_diff;
pub use system::{
    SystemPaths, built_at, configurations, generations, in_closure, needs_restart, out_path,
    profile_toplevel, restart_required, running_system, source_path,
};

#[derive(Debug)]
pub struct NixError(pub String);

impl std::fmt::Display for NixError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NixError {}

#[derive(Debug, Clone)]
pub struct NixTools {
    pub nix: std::path::PathBuf,
    pub env: Vec<(String, String)>,
}

impl Default for NixTools {
    fn default() -> Self {
        Self {
            nix: std::path::PathBuf::from("nix"),
            env: Vec::new(),
        }
    }
}

/// Evaluations have no natural end, unlike a build: a hung one (e.g. a
/// broken `builtins.fetchurl`) must not block a check forever.
const EVAL_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const EVAL_POLL_INTERVAL: Duration = Duration::from_millis(50);

pub(crate) fn run_nix(tools: &NixTools, args: &[&str]) -> Result<String, NixError> {
    run_nix_with_timeout(tools, args, EVAL_TIMEOUT)
}

pub(crate) fn run_nix_with_timeout(
    tools: &NixTools,
    args: &[&str],
    timeout: Duration,
) -> Result<String, NixError> {
    use std::os::unix::process::CommandExt;

    let mut command = std::process::Command::new(&tools.nix);
    command.args([
        "--extra-experimental-features",
        "nix-command flakes",
        "--option",
        "accept-flake-config",
        "false",
    ]);
    command.args(args);
    command.envs(tools.env.iter().cloned());
    command.stdin(std::process::Stdio::null());
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::piped());
    command.process_group(0);

    let mut child = command
        .spawn()
        .map_err(|error| NixError(format!("running {}: {error}", tools.nix.display())))?;
    let pid = child.id();
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    let stdout_handle = std::thread::spawn(move || read_all(stdout));
    let stderr_handle = std::thread::spawn(move || read_all(stderr));

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(EVAL_POLL_INTERVAL);
            }
            Ok(None) => {
                timed_out = true;
                build::signal_group(pid, Signal::KILL);
                break;
            }
            Err(_) => break,
        }
    }

    let stdout_text = stdout_handle.join().unwrap_or_default();
    let stderr_text = stderr_handle.join().unwrap_or_default();
    let status = child.wait();

    if timed_out {
        return Err(NixError(format!(
            "{} did not finish within {timeout:?}",
            tools.nix.display()
        )));
    }

    let status = status
        .map_err(|error| NixError(format!("waiting for {}: {error}", tools.nix.display())))?;
    if !status.success() {
        return Err(NixError(stderr_text.trim().to_string()));
    }
    Ok(stdout_text.trim().to_string())
}

fn read_all(mut reader: impl Read) -> String {
    let mut text = String::new();
    let _ = reader.read_to_string(&mut text);
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_nix_with_timeout_kills_a_hanging_process_group() {
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("sleep.pid");
        let script_path = dir.path().join("nix");
        std::fs::write(
            &script_path,
            "#!/bin/sh\nsleep 50 &\necho $! > \"$PIDFILE\"\nwait\n",
        )
        .unwrap();
        let mut permissions = std::fs::metadata(&script_path).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
        std::fs::set_permissions(&script_path, permissions).unwrap();

        let tools = NixTools {
            nix: script_path,
            env: vec![(
                "PIDFILE".to_string(),
                pidfile.to_string_lossy().into_owned(),
            )],
        };

        let started = Instant::now();
        let result = run_nix_with_timeout(&tools, &["eval"], Duration::from_millis(200));
        assert!(result.is_err());
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the timeout should cut the hang short, took {:?}",
            started.elapsed()
        );

        let pid: i32 = std::fs::read_to_string(&pidfile)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let still_running = std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .unwrap()
            .success();
        assert!(
            !still_running,
            "the background child of the hanging nix process should be killed with the group"
        );
    }
}
