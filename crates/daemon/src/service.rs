//! The session D-Bus service: the `io.github.gako358.FlakeUpdater1`
//! interface, and the rate limiter for `StatusChanged`.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::Duration;

use flake_updater_contracts::names::DAEMON_PATH;
use tokio::sync::{mpsc, oneshot};
use zbus::interface;
use zbus::object_server::SignalEmitter;

/// An event together with how the daemon replies to the D-Bus call that
/// produced it: `Ok(())` once `step` accepted it, `Err(message)` for
/// `InvalidAction`.
pub struct Request {
    pub event: flake_updater_contracts::state::Event,
    pub reply: oneshot::Sender<Result<(), String>>,
}

#[derive(zbus::DBusError, Debug)]
#[zbus(prefix = "io.github.gako358.FlakeUpdater1.Error")]
pub enum DaemonError {
    InvalidAction(String),
    InvalidArgument(String),
    #[zbus(error)]
    ZBus(zbus::Error),
}

pub struct DaemonInterface {
    pub requests: mpsc::UnboundedSender<Request>,
    pub status: tokio::sync::watch::Receiver<String>,
    pub history_path: PathBuf,
}

#[interface(name = "io.github.gako358.FlakeUpdater1")]
impl DaemonInterface {
    async fn get_status(&self) -> String {
        self.status.borrow().clone()
    }

    async fn get_history(&self) -> String {
        let entries = crate::history::load(&self.history_path).entries;
        serde_json::to_string(&entries).unwrap_or_else(|_| "[]".to_string())
    }

    async fn invoke(&self, action: String) -> Result<(), DaemonError> {
        let parsed = action
            .parse::<flake_updater_contracts::status::Action>()
            .map_err(|_| DaemonError::InvalidArgument(format!("unknown action '{action}'")))?;
        self.submit(flake_updater_contracts::state::Event::Invoke(parsed))
            .await
    }

    async fn choose(&self, path: String, configuration: String) -> Result<(), DaemonError> {
        self.submit(flake_updater_contracts::state::Event::Choose {
            path,
            configuration,
        })
        .await
    }

    #[zbus(property)]
    async fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }

    #[zbus(signal)]
    pub async fn status_changed(ctxt: &SignalEmitter<'_>, status: String) -> zbus::Result<()>;
}

impl DaemonInterface {
    async fn submit(
        &self,
        event: flake_updater_contracts::state::Event,
    ) -> Result<(), DaemonError> {
        let (reply, response) = oneshot::channel();
        self.requests
            .send(Request { event, reply })
            .map_err(|_| DaemonError::ZBus(zbus::Error::Failure("daemon loop stopped".into())))?;
        match response.await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(message)) => Err(DaemonError::InvalidAction(message)),
            Err(_) => Err(DaemonError::ZBus(zbus::Error::Failure(
                "daemon loop stopped".into(),
            ))),
        }
    }
}

pub async fn serve(connection: &zbus::Connection, interface: DaemonInterface) -> zbus::Result<()> {
    connection
        .object_server()
        .at(DAEMON_PATH, interface)
        .await?;
    Ok(())
}

pub async fn emit_status_changed(
    connection: &zbus::Connection,
    status: String,
) -> zbus::Result<()> {
    let emitter = SignalEmitter::new(connection, DAEMON_PATH)?;
    DaemonInterface::status_changed(&emitter, status).await
}

/// Caps `StatusChanged` at 5 signals per second while the phase is
/// unchanged; a phase change always goes out at once.
pub struct SignalLimiter {
    sent: VecDeque<Duration>,
}

impl SignalLimiter {
    pub fn new() -> Self {
        SignalLimiter {
            sent: VecDeque::with_capacity(5),
        }
    }

    /// `now` is any monotonically increasing clock reading. Returns whether
    /// a signal may be sent now, and records it when it may.
    pub fn allow(&mut self, now: Duration, force: bool) -> bool {
        if force {
            self.sent.clear();
            self.sent.push_back(now);
            return true;
        }
        while let Some(&oldest) = self.sent.front() {
            if now.saturating_sub(oldest) >= Duration::from_secs(1) {
                self.sent.pop_front();
            } else {
                break;
            }
        }
        if self.sent.len() < 5 {
            self.sent.push_back(now);
            true
        } else {
            false
        }
    }
}

impl Default for SignalLimiter {
    fn default() -> Self {
        Self::new()
    }
}

#[zbus::proxy(
    interface = "io.github.gako358.FlakeUpdater1",
    default_service = "io.github.gako358.FlakeUpdater1",
    default_path = "/io/github/gako358/FlakeUpdater1"
)]
pub trait FlakeUpdater1 {
    fn get_status(&self) -> zbus::Result<String>;
    fn get_history(&self) -> zbus::Result<String>;
    fn invoke(&self, action: &str) -> zbus::Result<()>;
    fn choose(&self, path: &str, configuration: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    fn status_changed(&self, status: String) -> zbus::Result<()>;

    #[zbus(property)]
    fn version(&self) -> zbus::Result<String>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_per_second_then_throttled() {
        let mut limiter = SignalLimiter::new();
        let base = Duration::from_secs(10);
        for i in 0..5 {
            assert!(limiter.allow(base + Duration::from_millis(i * 10), false));
        }
        assert!(!limiter.allow(base + Duration::from_millis(60), false));
    }

    #[test]
    fn phase_change_bypasses_the_limit() {
        let mut limiter = SignalLimiter::new();
        let base = Duration::from_secs(10);
        for i in 0..5 {
            assert!(limiter.allow(base + Duration::from_millis(i * 10), false));
        }
        assert!(limiter.allow(base + Duration::from_millis(60), true));
    }

    #[test]
    fn window_slides_after_a_second() {
        let mut limiter = SignalLimiter::new();
        let base = Duration::from_secs(10);
        for i in 0..5 {
            assert!(limiter.allow(base + Duration::from_millis(i * 10), false));
        }
        assert!(limiter.allow(base + Duration::from_millis(1_050), false));
    }
}
