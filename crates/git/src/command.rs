use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use rustix::process::{Pid, Signal, kill_process_group};

#[derive(Debug)]
pub struct GitError(pub String);

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for GitError {}

pub(crate) fn error(message: impl AsRef<str>) -> GitError {
    GitError(redact(message.as_ref()))
}

/// Strips `user[:pass]@` userinfo from any `scheme://...` substring, so a
/// credentialed remote URL never reaches a surfaced error.
fn redact(text: &str) -> String {
    let mut result = String::new();
    let mut rest = text;
    while let Some(pos) = rest.find("://") {
        result.push_str(&rest[..pos + 3]);
        let after = &rest[pos + 3..];
        let end = after
            .find(|c: char| c == '/' || c.is_whitespace())
            .unwrap_or(after.len());
        let authority = &after[..end];
        match authority.rfind('@') {
            Some(at) => result.push_str(&authority[at + 1..]),
            None => result.push_str(authority),
        }
        rest = &after[end..];
    }
    result.push_str(rest);
    result
}

pub fn command(dir: &Path, env: &[(String, String)]) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir);
    cmd.env_remove("GIT_DIR");
    cmd.env_remove("GIT_WORK_TREE");
    cmd.env_remove("GIT_INDEX_FILE");
    cmd.env_remove("GIT_ASKPASS");
    cmd.env_remove("SSH_ASKPASS");
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    cmd.env("GIT_OPTIONAL_LOCKS", "0");
    cmd.env("SSH_ASKPASS_REQUIRE", "never");
    cmd.env("LC_ALL", "C");
    cmd.env("GIT_SSH_COMMAND", ssh_command(dir, env));
    for (key, value) in env {
        if key != "GIT_SSH_COMMAND" {
            cmd.env(key, value);
        }
    }
    cmd
}

fn ssh_command(dir: &Path, env: &[(String, String)]) -> String {
    let base = env
        .iter()
        .find(|(key, _)| key == "GIT_SSH_COMMAND")
        .map(|(_, value)| value.clone())
        .or_else(|| std::env::var("GIT_SSH_COMMAND").ok())
        .or_else(|| core_ssh_command(dir))
        .unwrap_or_else(|| "ssh".to_string());
    format!("{base} -oBatchMode=yes -oConnectTimeout=20 -oControlMaster=no")
}

fn core_ssh_command(dir: &Path) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["config", "--get", "core.sshCommand"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8(output.stdout).ok()?;
    let value = value.trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

pub(crate) struct RawOutput {
    pub status: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Runs `command` in its own process group, killing the whole group if it is
/// still running after `timeout`. Never fails on a non-zero exit status.
pub(crate) fn run_raw(mut command: Command, timeout: Duration) -> Result<RawOutput, GitError> {
    command.process_group(0);
    command.stdin(Stdio::null());
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| error(format!("failed to start git: {e}")))?;
    let pid = Pid::from_child(&child);
    let mut stdout_pipe = child.stdout.take().expect("stdout is piped");
    let mut stderr_pipe = child.stderr.take().expect("stderr is piped");
    let stdout_thread = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout_pipe.read_to_end(&mut buf);
        buf
    });
    let stderr_thread = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr_pipe.read_to_end(&mut buf);
        buf
    });
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let timer = thread::spawn(move || {
        if done_rx.recv_timeout(timeout).is_err() {
            let _ = kill_process_group(pid, Signal::KILL);
        }
    });
    let status = child
        .wait()
        .map_err(|e| error(format!("failed to run git: {e}")))?;
    let _ = done_tx.send(());
    let _ = timer.join();
    let stdout = stdout_thread.join().unwrap_or_default();
    let stderr = stderr_thread.join().unwrap_or_default();
    Ok(RawOutput {
        status: status.code(),
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

pub fn run(command: Command, timeout: Duration) -> Result<String, GitError> {
    let output = run_raw(command, timeout)?;
    if output.status == Some(0) {
        Ok(output.stdout)
    } else {
        let message = if output.stderr.trim().is_empty() {
            format!("git exited with status {:?}", output.status)
        } else {
            output.stderr.trim().to_string()
        };
        Err(error(message))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_strips_credentials_from_urls_in_error_text() {
        let text = "fatal: unable to access 'https://user:token@example.com/repo.git/': The requested URL returned error: 403";
        let redacted = redact(text);
        assert_eq!(
            redacted,
            "fatal: unable to access 'https://example.com/repo.git/': The requested URL returned error: 403"
        );
        assert!(!redacted.contains("user"));
        assert!(!redacted.contains("token"));
    }

    #[test]
    fn redact_leaves_url_without_credentials_unchanged() {
        let text = "fatal: repository 'https://example.com/repo.git' not found";
        assert_eq!(redact(text), text);
    }

    #[test]
    fn run_redacts_credentials_from_a_failing_commands_stderr() {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(
            "echo \"fatal: unable to access 'https://user:secret@example.com/repo.git/'\" 1>&2; exit 128",
        );
        let err = run(cmd, Duration::from_secs(5)).unwrap_err();
        assert!(!err.0.contains("secret"));
        assert!(err.0.contains("https://example.com/repo.git"));
    }
}
