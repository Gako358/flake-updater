use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use flake_updater_contracts::config::TargetKind;
use flake_updater_contracts::state::{BuildFailure, BuildOutcome};
use flake_updater_contracts::status::Progress;
use rustix::process::{Pid, Signal, kill_process_group};

use crate::NixTools;
use crate::closure::closure_diff;
use crate::progress::Tracker;

const KILL_GRACE: Duration = Duration::from_secs(10);
const POLL_INTERVAL: Duration = Duration::from_millis(100);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);

const AUTHENTICATION_HINT: &str =
    "An input may need authentication. Set access-tokens in nix.conf or load your ssh key.";
const AUTHENTICATION_PATTERNS: [&str; 5] = [
    "HTTP error 401",
    "HTTP error 403",
    "HTTP error 404",
    "Permission denied (publickey)",
    "could not read Username",
];

const MISSING_CONFIGURATION_HINT: &str = "Set services.flake-updater.settings.configuration to \
the name of this computer's configuration.";

#[derive(Clone, Default)]
pub struct CancelToken(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl CancelToken {
    pub fn cancel(&self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

pub fn installable(flake_url: &str, kind: TargetKind, configuration: &str) -> String {
    match kind {
        TargetKind::Nixos => {
            format!(
                "{flake_url}#nixosConfigurations.\"{configuration}\".config.system.build.toplevel"
            )
        }
        TargetKind::HomeManager => {
            format!("{flake_url}#homeConfigurations.\"{configuration}\".activationPackage")
        }
    }
}

pub fn build(
    tools: &NixTools,
    installable: &str,
    out_link: &Path,
    previous_toplevel: &str,
    cancel: &CancelToken,
    on_progress: &mut dyn FnMut(Progress),
) -> Result<BuildOutcome, BuildFailure> {
    let args: Vec<&OsStr> = vec![
        OsStr::new("--extra-experimental-features"),
        OsStr::new("nix-command flakes"),
        OsStr::new("--option"),
        OsStr::new("accept-flake-config"),
        OsStr::new("false"),
        OsStr::new("build"),
        OsStr::new("--no-write-lock-file"),
        OsStr::new("--out-link"),
        out_link.as_os_str(),
        OsStr::new("--print-out-paths"),
        OsStr::new("--log-format"),
        OsStr::new("internal-json"),
        OsStr::new(installable),
    ];

    let (stdout_text, mut tracker) =
        match run_logged(tools, "nix build", &args, cancel, on_progress) {
            Ok(ok) => ok,
            Err(BuildFailure::Cancelled) => return Err(BuildFailure::Cancelled),
            Err(BuildFailure::Failed { message, log }) => {
                return Err(BuildFailure::Failed {
                    message: apply_missing_configuration_hint(&message),
                    log,
                });
            }
        };

    let toplevel = stdout_text
        .lines()
        .next_back()
        .unwrap_or("")
        .trim()
        .to_string();
    if toplevel.is_empty() {
        return Err(BuildFailure::Failed {
            message: "nix build produced no output path".to_string(),
            log: tracker.error_log(),
        });
    }

    let downloaded_bytes = tracker.downloaded_bytes();
    on_progress(tracker.mark(90, "Comparing packages"));
    let closure = if previous_toplevel.is_empty() {
        None
    } else {
        closure_diff(tools, previous_toplevel, &toplevel).ok()
    };

    Ok(BuildOutcome {
        toplevel,
        previous_toplevel: previous_toplevel.to_string(),
        downloaded_bytes,
        closure,
        local: None,
    })
}

pub fn check(
    tools: &NixTools,
    flake_url: &str,
    cancel: &CancelToken,
    on_progress: &mut dyn FnMut(Progress),
) -> Result<(), BuildFailure> {
    let args: Vec<&OsStr> = vec![
        OsStr::new("--extra-experimental-features"),
        OsStr::new("nix-command flakes"),
        OsStr::new("--option"),
        OsStr::new("accept-flake-config"),
        OsStr::new("false"),
        OsStr::new("flake"),
        OsStr::new("check"),
        OsStr::new("--no-write-lock-file"),
        OsStr::new("--log-format"),
        OsStr::new("internal-json"),
        OsStr::new(flake_url),
    ];

    match run_logged(tools, "nix flake check", &args, cancel, on_progress) {
        Ok(_) => Ok(()),
        Err(BuildFailure::Cancelled) => Err(BuildFailure::Cancelled),
        Err(BuildFailure::Failed { message, log }) => Err(BuildFailure::Failed {
            message: format!("nix flake check failed: {message}"),
            log,
        }),
    }
}

/// Shared by `build` and `check`: spawns `tools.nix` with `args`, applies the
/// git-free environment, streams the internal-json log into a `Tracker` while
/// forwarding throttled progress, kills the process group on cancellation,
/// and turns a non-zero exit into a `BuildFailure` with the authentication
/// hint applied. `name` only names the fallback message when no error line
/// was seen.
fn run_logged(
    tools: &NixTools,
    name: &str,
    args: &[&OsStr],
    cancel: &CancelToken,
    on_progress: &mut dyn FnMut(Progress),
) -> Result<(String, Tracker), BuildFailure> {
    let mut command = Command::new(&tools.nix);
    command
        .args(args)
        .envs(tools.env.iter().cloned())
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_ASKPASS")
        .env_remove("SSH_ASKPASS")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);

    let mut child = command.spawn().map_err(|error| BuildFailure::Failed {
        message: format!("starting {}: {error}", tools.nix.display()),
        log: Vec::new(),
    })?;

    let pid = child.id();
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");

    let stdout_handle = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = BufReader::new(stdout).read_to_string(&mut text);
        text
    });

    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stderr);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if tx.send(std::mem::take(&mut line)).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let mut tracker = Tracker::new();
    let mut cancelled = false;
    let mut kill_deadline: Option<Instant> = None;
    // Nix's log can produce dozens of lines a second; forward at most about
    // 5 updates a second to on_progress, but never drop the latest value.
    let mut pending: Option<Progress> = None;
    let mut last_sent: Option<Progress> = None;
    let mut last_sent_at = Instant::now();

    loop {
        match rx.recv_timeout(POLL_INTERVAL) {
            Ok(line) => {
                if let Some(progress) = tracker.process_line(line.trim_end_matches(['\n', '\r'])) {
                    pending = Some(progress);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        let due = last_sent.is_none() || last_sent_at.elapsed() >= PROGRESS_INTERVAL;
        if due
            && let Some(progress) = &pending
            && last_sent.as_ref() != Some(progress)
        {
            on_progress(progress.clone());
            last_sent = pending.take();
            last_sent_at = Instant::now();
        }

        if cancel.is_cancelled() && !cancelled {
            cancelled = true;
            signal_group(pid, Signal::INT);
            kill_deadline = Some(Instant::now() + KILL_GRACE);
        }

        if let Some(deadline) = kill_deadline
            && Instant::now() >= deadline
        {
            signal_group(pid, Signal::KILL);
            kill_deadline = None;
        }
    }

    // Throttling above may have held back the last computed value; always
    // deliver it once the log stream ends.
    if let Some(progress) = pending
        && last_sent.as_ref() != Some(&progress)
    {
        on_progress(progress);
    }

    let stdout_text = stdout_handle.join().unwrap_or_default();
    let status = child.wait();

    if cancelled {
        return Err(BuildFailure::Cancelled);
    }

    let status = status.map_err(|error| BuildFailure::Failed {
        message: format!("waiting for {}: {error}", tools.nix.display()),
        log: tracker.error_log(),
    })?;

    if !status.success() {
        let log = tracker.error_log();
        let message = tracker
            .error_message()
            .unwrap_or_else(|| format!("{name} exited with {status}"));
        let message = apply_authentication_hint(&message, &log);
        return Err(BuildFailure::Failed { message, log });
    }

    Ok((stdout_text, tracker))
}

pub(crate) fn signal_group(pid: u32, signal: Signal) {
    if let Some(pid) = Pid::from_raw(pid as i32) {
        let _ = kill_process_group(pid, signal);
    }
}

fn apply_authentication_hint(message: &str, log: &[String]) -> String {
    let haystack = format!("{message}\n{}", log.join("\n"));
    if AUTHENTICATION_PATTERNS
        .iter()
        .any(|pattern| haystack.contains(pattern))
    {
        format!("{message}\n{AUTHENTICATION_HINT}")
    } else {
        message.to_string()
    }
}

fn apply_missing_configuration_hint(message: &str) -> String {
    if message.contains("does not provide attribute") {
        format!("{message}\n{MISSING_CONFIGURATION_HINT}")
    } else {
        message.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installable_matches_the_nix_rules_for_each_target_kind() {
        assert_eq!(
            installable("path:/flake", TargetKind::Nixos, "my-host"),
            "path:/flake#nixosConfigurations.\"my-host\".config.system.build.toplevel"
        );
        assert_eq!(
            installable("path:/flake", TargetKind::HomeManager, "me@my-host"),
            "path:/flake#homeConfigurations.\"me@my-host\".activationPackage"
        );
    }

    #[test]
    fn build_throttles_progress_calls_but_always_delivers_the_last_value() {
        let dir = tempfile::tempdir().unwrap();
        let mut script = "#!/bin/sh\ncat <<'NIXFIXTURE' >&2\n".to_string();
        script.push_str(
            r#"@nix {"action":"start","fields":[],"id":1,"level":0,"parent":0,"text":"","type":101}
"#,
        );
        for done in (0..=1000).step_by(100) {
            script.push_str(&format!(
                "@nix {{\"action\":\"result\",\"fields\":[{done},1000,1,0],\"id\":1,\"type\":105}}\n"
            ));
        }
        script.push_str("@nix {\"action\":\"stop\",\"id\":1}\n");
        script.push_str("NIXFIXTURE\n");
        script.push_str("echo '/nix/store/zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz-example-system'\n");

        let script_path = dir.path().join("nix");
        std::fs::write(&script_path, &script).unwrap();
        let mut permissions = std::fs::metadata(&script_path).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
        std::fs::set_permissions(&script_path, permissions).unwrap();

        let tools = NixTools {
            nix: script_path,
            env: Vec::new(),
        };
        let cancel = CancelToken::default();
        let out_link = dir.path().join("pending-build");
        let mut progresses = Vec::new();

        build(
            &tools,
            "flake#installable",
            &out_link,
            "",
            &cancel,
            &mut |progress| {
                progresses.push(progress);
            },
        )
        .unwrap();

        // 13 lines (start + 11 results + stop) would each produce a
        // distinct value without throttling; forwarding should collapse
        // that burst into a handful of calls plus the final "Comparing
        // packages" marker.
        assert!(
            progresses.len() < 13,
            "expected throttling to reduce the number of calls, got {}: {progresses:?}",
            progresses.len()
        );

        let last = progresses.last().unwrap();
        assert_eq!(last.text, "Comparing packages");

        let before_last = &progresses[progresses.len() - 2];
        assert_eq!(
            before_last.percent, 90,
            "the fully-downloaded value must not be dropped by throttling: {progresses:?}"
        );
    }
}
