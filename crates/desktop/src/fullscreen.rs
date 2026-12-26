use std::path::Path;
use std::time::Duration;

use flake_updater_contracts::state::Fullscreen;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

use crate::{Desktop, DesktopKind};

const TIMEOUT: Duration = Duration::from_secs(2);

pub async fn fullscreen(desktop: &Desktop) -> Fullscreen {
    match desktop.kind {
        DesktopKind::None => Fullscreen::NoDesktop,
        DesktopKind::Other => Fullscreen::Unknown,
        DesktopKind::Hyprland => match &desktop.hyprland_socket {
            Some(socket) => classify(query(socket).await),
            None => Fullscreen::Unknown,
        },
    }
}

fn classify(response: std::io::Result<String>) -> Fullscreen {
    let Ok(response) = response else {
        return Fullscreen::Unknown;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&response) else {
        return Fullscreen::Unknown;
    };
    match value.get("fullscreen").and_then(serde_json::Value::as_i64) {
        Some(mode) if mode >= 2 => Fullscreen::Active,
        _ => Fullscreen::Inactive,
    }
}

/// `true` when the socket answers the Hyprland IPC protocol within the timeout.
pub(crate) async fn answers(socket: &Path) -> bool {
    query(socket).await.is_ok()
}

async fn query(socket: &Path) -> std::io::Result<String> {
    tokio::time::timeout(TIMEOUT, query_inner(socket))
        .await
        .map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::TimedOut, "Hyprland socket timed out")
        })?
}

async fn query_inner(socket: &Path) -> std::io::Result<String> {
    let mut stream = UnixStream::connect(socket).await?;
    stream.write_all(b"j/activewindow").await?;
    stream.shutdown().await?;
    let mut response = String::new();
    stream.read_to_string(&mut response).await?;
    Ok(response)
}

#[cfg(test)]
mod tests {
    use tokio::net::UnixListener;

    use super::*;

    async fn serve_once(listener: UnixListener, reply: &'static str) {
        if let Ok((mut stream, _)) = listener.accept().await {
            let mut request = Vec::new();
            let _ = tokio::io::AsyncReadExt::read_to_end(&mut stream, &mut request).await;
            let _ = stream.write_all(reply.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    }

    fn socket_path(dir: &tempfile::TempDir) -> std::path::PathBuf {
        dir.path().join(".socket.sock")
    }

    #[tokio::test]
    async fn active_fullscreen_window_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let path = socket_path(&dir);
        let listener = UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(serve_once(listener, r#"{"fullscreen":2}"#));

        let desktop = Desktop {
            kind: DesktopKind::Hyprland,
            hyprland_socket: Some(path),
            ssh_auth_sock: None,
        };
        assert_eq!(fullscreen(&desktop).await, Fullscreen::Active);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn non_fullscreen_window_is_inactive() {
        let dir = tempfile::tempdir().unwrap();
        let path = socket_path(&dir);
        let listener = UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(serve_once(listener, r#"{"fullscreen":0}"#));

        let desktop = Desktop {
            kind: DesktopKind::Hyprland,
            hyprland_socket: Some(path),
            ssh_auth_sock: None,
        };
        assert_eq!(fullscreen(&desktop).await, Fullscreen::Inactive);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn no_active_window_is_inactive() {
        let dir = tempfile::tempdir().unwrap();
        let path = socket_path(&dir);
        let listener = UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(serve_once(listener, "{}"));

        let desktop = Desktop {
            kind: DesktopKind::Hyprland,
            hyprland_socket: Some(path),
            ssh_auth_sock: None,
        };
        assert_eq!(fullscreen(&desktop).await, Fullscreen::Inactive);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_dead_socket_is_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let path = socket_path(&dir);
        // A path that nothing listens on: connecting fails immediately.
        let desktop = Desktop {
            kind: DesktopKind::Hyprland,
            hyprland_socket: Some(path),
            ssh_auth_sock: None,
        };
        assert_eq!(fullscreen(&desktop).await, Fullscreen::Unknown);
    }

    #[tokio::test]
    async fn no_desktop_is_reported_without_probing() {
        let desktop = Desktop {
            kind: DesktopKind::None,
            hyprland_socket: None,
            ssh_auth_sock: None,
        };
        assert_eq!(fullscreen(&desktop).await, Fullscreen::NoDesktop);
    }

    #[tokio::test]
    async fn other_desktops_are_unknown() {
        let desktop = Desktop {
            kind: DesktopKind::Other,
            hyprland_socket: None,
            ssh_auth_sock: None,
        };
        assert_eq!(fullscreen(&desktop).await, Fullscreen::Unknown);
    }
}
