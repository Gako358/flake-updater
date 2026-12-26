//! Exit-code behaviour of the compiled `flake-updater` binary, per the
//! Command line contract.

use std::process::Command;
use std::time::{Duration, Instant};

use flake_updater_contracts::names::{DAEMON_NAME, DAEMON_PATH};
use flake_updater_contracts::status::{Phase, Status};

fn binary() -> Command {
    Command::new(env!("CARGO_BIN_EXE_flake-updater"))
}

/// No session bus to find, and no daemon behind it either.
fn without_a_session_bus(command: &mut Command) -> &mut Command {
    command.env(
        "DBUS_SESSION_BUS_ADDRESS",
        "unix:path=/nonexistent/flake-updater-test.sock",
    )
}

#[test]
fn clean_count_outside_2_to_99_is_a_usage_error() {
    let status = binary()
        .args(["update", "--clean", "1"])
        .status()
        .expect("failed to run the binary");
    assert_eq!(status.code(), Some(2));
}

#[test]
fn an_unknown_subcommand_is_a_usage_error() {
    let status = binary()
        .arg("not-a-real-command")
        .status()
        .expect("failed to run the binary");
    assert_eq!(status.code(), Some(2));
}

#[test]
fn status_without_a_daemon_is_exit_3() {
    let status = without_a_session_bus(binary().arg("status"))
        .status()
        .expect("failed to run the binary");
    assert_eq!(status.code(), Some(3));
}

#[test]
fn check_without_a_daemon_is_exit_3() {
    let status = without_a_session_bus(binary().arg("check"))
        .status()
        .expect("failed to run the binary");
    assert_eq!(status.code(), Some(3));
}

#[test]
fn test_without_a_daemon_is_exit_3() {
    let status = without_a_session_bus(binary().arg("test"))
        .status()
        .expect("failed to run the binary");
    assert_eq!(status.code(), Some(3));
}

#[test]
fn setup_without_a_path_or_a_daemon_is_exit_3() {
    // Exercises the "no path given" -> `invoke setup` branch up to the
    // point where it needs the daemon, which this test deliberately lacks.
    let status = without_a_session_bus(binary().arg("setup"))
        .status()
        .expect("failed to run the binary");
    assert_eq!(status.code(), Some(3));
}

#[test]
fn setup_configuration_without_a_path_is_a_usage_error() {
    let status = binary()
        .args(["setup", "--configuration", "my-host"])
        .status()
        .expect("failed to run the binary");
    assert_eq!(status.code(), Some(2));
}

#[test]
fn setup_with_a_path_and_no_daemon_is_exit_3() {
    // Exercises the "path given" -> `Choose` branch up to the same point.
    let status = without_a_session_bus(binary().args(["setup", "/etc/nixos"]))
        .status()
        .expect("failed to run the binary");
    assert_eq!(status.code(), Some(3));
}

#[test]
fn install_without_a_daemon_is_exit_3() {
    let status = without_a_session_bus(binary().arg("install"))
        .status()
        .expect("failed to run the binary");
    assert_eq!(status.code(), Some(3));
}

#[test]
fn history_without_a_daemon_is_exit_3() {
    let status = without_a_session_bus(binary().arg("history"))
        .status()
        .expect("failed to run the binary");
    assert_eq!(status.code(), Some(3));
}

/// Skips only when there is no bus to even try (a local sandbox); under
/// `dbus-run-session` (`checks.x86_64-linux.tests`) one is always present,
/// so a connection failure there is a real test failure, not a skip.
async fn session_for_test() -> Option<zbus::Connection> {
    std::env::var_os("DBUS_SESSION_BUS_ADDRESS")?;
    Some(
        zbus::Connection::session()
            .await
            .expect("DBUS_SESSION_BUS_ADDRESS is set but the session bus did not answer"),
    )
}

async fn get_status(connection: &zbus::Connection) -> zbus::Result<String> {
    connection
        .call_method(
            Some(DAEMON_NAME),
            DAEMON_PATH,
            Some(DAEMON_NAME),
            "GetStatus",
            &(),
        )
        .await?
        .body()
        .deserialize()
}

/// A session-bus `systemd1` that only answers `Environment` after a
/// deliberate delay: the daemon reads it (`resolve_current_ui`) on every
/// start, so this turns a race that depends on how fast or busy the
/// sandbox happens to be into one wide enough for a test to catch reliably.
struct FakeSystemd;

#[zbus::interface(name = "org.freedesktop.systemd1.Manager")]
impl FakeSystemd {
    #[zbus(property)]
    async fn environment(&self) -> Vec<String> {
        tokio::time::sleep(Duration::from_millis(500)).await;
        Vec::new()
    }
}

/// Regression for a daemon started with a preset checkout and no saved
/// selection: once its name is claimed, a client must see phase `setup`
/// (`Started` moves a preset checkout there before anything else is
/// possible), never the stale `idle` of a freshly loaded or default state.
#[tokio::test]
async fn a_preset_checkout_never_reports_idle_before_setup_is_checked() {
    let Some(connection) = session_for_test().await else {
        return;
    };

    let fake_systemd = zbus::Connection::session()
        .await
        .expect("DBUS_SESSION_BUS_ADDRESS is set but the session bus did not answer");
    fake_systemd
        .object_server()
        .at("/org/freedesktop/systemd1", FakeSystemd)
        .await
        .expect("failed to register the fake systemd1");
    let Ok(()) = fake_systemd.request_name("org.freedesktop.systemd1").await else {
        // A real systemd1 already owns the name on this bus; cannot force
        // the race here.
        return;
    };

    let state_dir = tempfile::tempdir().expect("failed to create a scratch state directory");
    let config_dir = tempfile::tempdir().expect("failed to create a scratch config directory");
    let config_path = config_dir.path().join("config.json");
    let checkout = config_dir.path().join("checkout-that-does-not-exist");
    std::fs::write(
        &config_path,
        format!(
            r#"{{"kind":"nixos","checkout":{:?}}}"#,
            checkout.to_str().unwrap()
        ),
    )
    .expect("failed to write the config file");

    let mut daemon = tokio::process::Command::new(env!("CARGO_BIN_EXE_flake-updater"))
        .arg("daemon")
        .env("FLAKE_UPDATER_CONFIG", &config_path)
        .env("XDG_STATE_HOME", state_dir.path())
        .env("HOME", config_dir.path())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("failed to start the daemon");

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut saw_any = false;
    let mut saw_idle = false;
    let mut saw_setup = false;
    while Instant::now() < deadline && !saw_setup && !saw_idle {
        let Ok(text) = get_status(&connection).await else {
            continue;
        };
        let status: Status =
            serde_json::from_str(&text).expect("GetStatus must return a valid Status");
        saw_any = true;
        match status.phase {
            Phase::Setup => saw_setup = true,
            Phase::Idle => saw_idle = true,
            _ => {}
        }
    }

    let _ = daemon.kill().await;
    let _ = daemon.wait().await;

    assert!(saw_any, "the daemon never answered GetStatus in time");
    assert!(
        !saw_idle,
        "a preset checkout must never be reported idle before the setup check runs"
    );
    assert!(saw_setup, "a preset checkout must reach phase setup");
}

#[test]
fn internal_home_rejects_a_malformed_operation_id() {
    let status = binary()
        .args(["internal-home", "activate", "not-hex", "42"])
        .status()
        .expect("failed to run the binary");
    assert_eq!(status.code(), Some(2));
}

#[test]
fn internal_home_rejects_a_malformed_roll_back_operation_id() {
    let status = binary()
        .args([
            "internal-home",
            "roll-back",
            "0123456789abcdef0123456789abcdef",
            "not-hex",
        ])
        .status()
        .expect("failed to run the binary");
    assert_eq!(status.code(), Some(2));
}
