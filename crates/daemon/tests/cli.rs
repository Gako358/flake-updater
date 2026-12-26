//! Exit-code behaviour of the compiled `flake-updater` binary, per the
//! Command line contract.

use std::process::Command;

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
