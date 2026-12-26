use std::collections::HashMap;
use std::path::{Path, PathBuf};

use flake_updater_contracts::config::Ui;
use flake_updater_contracts::names::{APP_ID, APP_PATH, PANEL_UNIT};

use crate::fullscreen;
use crate::{Desktop, DesktopKind};

const SYSTEMD_NAME: &str = "org.freedesktop.systemd1";
const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";
const SYSTEMD_MANAGER: &str = "org.freedesktop.systemd1.Manager";
const LOGIN1_NAME: &str = "org.freedesktop.login1";
const LOGIN1_PATH: &str = "/org/freedesktop/login1";
const LOGIN1_MANAGER: &str = "org.freedesktop.login1.Manager";
const DBUS_NAME: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const APPLICATION_IFACE: &str = "org.freedesktop.Application";
const NO_SUCH_UNIT: &str = "org.freedesktop.systemd1.NoSuchUnit";

/// Read again each time, never cached.
pub async fn desktop(session: &zbus::Connection) -> Desktop {
    let environment = read_environment(session).await;
    resolve(&environment).await
}

async fn read_environment(session: &zbus::Connection) -> Vec<String> {
    let Ok(proxy) = zbus::Proxy::new(session, SYSTEMD_NAME, SYSTEMD_PATH, SYSTEMD_MANAGER).await
    else {
        return Vec::new();
    };
    proxy
        .get_property::<Vec<String>>("Environment")
        .await
        .unwrap_or_default()
}

fn parse_environment(environment: &[String]) -> HashMap<&str, &str> {
    environment
        .iter()
        .filter_map(|entry| entry.split_once('='))
        .collect()
}

pub(crate) async fn resolve(environment: &[String]) -> Desktop {
    let vars = parse_environment(environment);
    let ssh_auth_sock = vars.get("SSH_AUTH_SOCK").map(|value| value.to_string());

    if let Some(current_desktop) = vars.get("XDG_CURRENT_DESKTOP") {
        if current_desktop
            .split(':')
            .any(|part| part.eq_ignore_ascii_case("Hyprland"))
        {
            return Desktop {
                kind: DesktopKind::Hyprland,
                hyprland_socket: hyprland_socket_candidate(&vars),
                ssh_auth_sock,
            };
        }
    } else if let Some(socket) = hyprland_socket_candidate(&vars)
        && fullscreen::answers(&socket).await
    {
        return Desktop {
            kind: DesktopKind::Hyprland,
            hyprland_socket: Some(socket),
            ssh_auth_sock,
        };
    }

    if vars.contains_key("WAYLAND_DISPLAY") || vars.contains_key("DISPLAY") {
        return Desktop {
            kind: DesktopKind::Other,
            hyprland_socket: None,
            ssh_auth_sock,
        };
    }

    Desktop {
        kind: DesktopKind::None,
        hyprland_socket: None,
        ssh_auth_sock,
    }
}

fn hyprland_socket_candidate(vars: &HashMap<&str, &str>) -> Option<PathBuf> {
    let runtime_dir = vars.get("XDG_RUNTIME_DIR")?;
    let hypr_dir = Path::new(runtime_dir).join("hypr");
    if let Some(signature) = vars.get("HYPRLAND_INSTANCE_SIGNATURE") {
        return Some(hypr_dir.join(signature).join(".socket.sock"));
    }
    let mut entries = std::fs::read_dir(&hypr_dir)
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_dir());
    let only = entries.next()?;
    if entries.next().is_some() {
        return None;
    }
    Some(only.path().join(".socket.sock"))
}

/// Never `Auto`.
pub fn resolve_ui(configured: Ui, desktop: &Desktop) -> Ui {
    match configured {
        Ui::Gtk => Ui::Gtk,
        Ui::Panel => Ui::Panel,
        Ui::Auto => match desktop.kind {
            DesktopKind::Hyprland => Ui::Panel,
            DesktopKind::Other | DesktopKind::None => Ui::Gtk,
        },
    }
}

async fn start_unit(session: &zbus::Connection, member: &str) -> zbus::Result<()> {
    let proxy = zbus::Proxy::new(session, SYSTEMD_NAME, SYSTEMD_PATH, SYSTEMD_MANAGER).await?;
    match proxy
        .call::<_, _, zbus::zvariant::OwnedObjectPath>(member, &(PANEL_UNIT, "replace"))
        .await
    {
        Ok(_) => Ok(()),
        Err(zbus::Error::MethodError(name, _, _)) if name.as_str() == NO_SUCH_UNIT => Ok(()),
        Err(error) => Err(error),
    }
}

/// `systemd1 StartUnit(PANEL_UNIT, "replace")`.
pub async fn open_panel(session: &zbus::Connection) -> zbus::Result<()> {
    start_unit(session, "StartUnit").await
}

/// `RestartUnit`.
pub async fn restart_panel(session: &zbus::Connection) -> zbus::Result<()> {
    start_unit(session, "RestartUnit").await
}

/// `StopUnit`, a missing unit is fine.
pub async fn close_panel(session: &zbus::Connection) -> zbus::Result<()> {
    start_unit(session, "StopUnit").await
}

/// `login1 Manager.Reboot(true)`.
pub async fn reboot() -> zbus::Result<()> {
    let connection = zbus::Connection::system().await?;
    let proxy = zbus::Proxy::new(&connection, LOGIN1_NAME, LOGIN1_PATH, LOGIN1_MANAGER).await?;
    proxy.call::<_, _, ()>("Reboot", &(true,)).await
}

pub async fn open_app(session: &zbus::Connection, token: Option<&str>) -> zbus::Result<()> {
    let proxy = zbus::Proxy::new(session, APP_ID, APP_PATH, APPLICATION_IFACE).await?;
    let mut platform_data: HashMap<&str, zbus::zvariant::Value<'_>> = HashMap::new();
    if let Some(token) = token {
        platform_data.insert("activation-token", token.into());
    }
    proxy.call::<_, _, ()>("Activate", &(platform_data,)).await
}

/// Opens only if `APP_ID` has no owner.
pub async fn ensure_app(session: &zbus::Connection) -> zbus::Result<()> {
    let proxy = zbus::Proxy::new(session, DBUS_NAME, DBUS_PATH, DBUS_NAME).await?;
    let has_owner: bool = proxy.call("NameHasOwner", &(APP_ID,)).await?;
    if has_owner {
        return Ok(());
    }
    open_app(session, None).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> Vec<String> {
        pairs
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect()
    }

    #[tokio::test]
    async fn no_display_variables_is_no_desktop() {
        let desktop = resolve(&env(&[("PATH", "/usr/bin")])).await;
        assert_eq!(desktop.kind, DesktopKind::None);
    }

    #[tokio::test]
    async fn explicit_hyprland_desktop_is_trusted_even_without_a_socket() {
        let desktop = resolve(&env(&[
            ("XDG_CURRENT_DESKTOP", "Hyprland"),
            ("WAYLAND_DISPLAY", "wayland-1"),
        ]))
        .await;
        assert_eq!(desktop.kind, DesktopKind::Hyprland);
        assert_eq!(desktop.hyprland_socket, None);
    }

    #[tokio::test]
    async fn gnome_like_desktop_is_other() {
        let desktop = resolve(&env(&[
            ("XDG_CURRENT_DESKTOP", "GNOME"),
            ("WAYLAND_DISPLAY", "wayland-0"),
        ]))
        .await;
        assert_eq!(desktop.kind, DesktopKind::Other);
    }

    #[tokio::test]
    async fn a_sole_answering_socket_is_detected_without_the_desktop_variable() {
        let dir = tempfile::tempdir().unwrap();
        let runtime_dir = dir.path();
        let hypr_dir = runtime_dir.join("hypr").join("sig-1");
        std::fs::create_dir_all(&hypr_dir).unwrap();
        let socket_path = hypr_dir.join(".socket.sock");
        let listener = tokio::net::UnixListener::bind(&socket_path).unwrap();
        let server = tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = Vec::new();
                let _ = stream.read_to_end(&mut buf).await;
                let _ = stream.write_all(b"{}").await;
                let _ = stream.shutdown().await;
            }
        });

        let desktop = resolve(&env(&[
            ("XDG_RUNTIME_DIR", runtime_dir.to_str().unwrap()),
            ("WAYLAND_DISPLAY", "wayland-1"),
        ]))
        .await;
        assert_eq!(desktop.kind, DesktopKind::Hyprland);
        assert_eq!(desktop.hyprland_socket, Some(socket_path));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_dead_hyprland_socket_falls_back_to_other() {
        let dir = tempfile::tempdir().unwrap();
        let runtime_dir = dir.path();
        let hypr_dir = runtime_dir.join("hypr").join("sig-1");
        std::fs::create_dir_all(&hypr_dir).unwrap();
        // No listener is bound: the socket path exists only as a plain file, never answering.
        std::fs::write(hypr_dir.join(".socket.sock"), b"").unwrap();

        let desktop = resolve(&env(&[
            ("XDG_RUNTIME_DIR", runtime_dir.to_str().unwrap()),
            ("WAYLAND_DISPLAY", "wayland-1"),
        ]))
        .await;
        assert_eq!(desktop.kind, DesktopKind::Other);
    }

    #[test]
    fn resolve_ui_never_returns_auto() {
        let hyprland = Desktop {
            kind: DesktopKind::Hyprland,
            hyprland_socket: None,
            ssh_auth_sock: None,
        };
        let other = Desktop {
            kind: DesktopKind::Other,
            hyprland_socket: None,
            ssh_auth_sock: None,
        };
        let none = Desktop {
            kind: DesktopKind::None,
            hyprland_socket: None,
            ssh_auth_sock: None,
        };
        assert_eq!(resolve_ui(Ui::Auto, &hyprland), Ui::Panel);
        assert_eq!(resolve_ui(Ui::Auto, &other), Ui::Gtk);
        assert_eq!(resolve_ui(Ui::Auto, &none), Ui::Gtk);
        assert_eq!(resolve_ui(Ui::Gtk, &hyprland), Ui::Gtk);
        assert_eq!(resolve_ui(Ui::Panel, &other), Ui::Panel);
    }
}
