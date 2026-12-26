use flake_updater_contracts::history::HistoryEntry;
use flake_updater_contracts::names::{DAEMON_NAME, DAEMON_PATH};
use flake_updater_contracts::status::{Action, Status};
use gtk::gio;
use gtk::gio::prelude::DBusProxyExt;
use gtk::glib;
use gtk::glib::prelude::{ObjectExt, ToVariant};

/// Matches the daemon's own 10 s contract for "not enabled for this user".
const CALL_TIMEOUT_MS: i32 = 10_000;

#[derive(Debug, Clone)]
pub struct ClientError(pub String);

impl std::fmt::Display for ClientError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for ClientError {}

#[derive(Clone)]
pub struct Client {
    proxy: gio::DBusProxy,
}

impl Client {
    pub async fn connect() -> Result<Client, ClientError> {
        let proxy = gio::DBusProxy::for_bus_future(
            gio::BusType::Session,
            gio::DBusProxyFlags::NONE,
            None,
            DAEMON_NAME,
            DAEMON_PATH,
            DAEMON_NAME,
        )
        .await
        .map_err(|error| ClientError(error.to_string()))?;
        Ok(Client { proxy })
    }

    pub fn has_owner(&self) -> bool {
        self.proxy.name_owner().is_some()
    }

    // `connect_g_name_owner_notify`/`connect_g_signal` require `Send + Sync` closures,
    // which the Rc-based UI state cannot offer. The generic, main-context-only
    // `_local` connectors give the same callbacks without that bound.
    pub fn connect_owner_changed(&self, callback: impl Fn() + 'static) {
        self.proxy
            .connect_notify_local(Some("g-name-owner"), move |_, _| callback());
    }

    pub fn connect_status_changed(&self, callback: impl Fn(Status) + 'static) {
        self.proxy.connect_local("g-signal", false, move |values| {
            let signal_name: String = values
                .get(2)
                .and_then(|value| value.get::<String>().ok())
                .unwrap_or_default();
            if signal_name == "StatusChanged"
                && let Some(parameters) = values
                    .get(3)
                    .and_then(|value| value.get::<glib::Variant>().ok())
                && let Some(status) = decode_status(&parameters)
            {
                callback(status);
            }
            None
        });
    }

    pub async fn get_status(&self) -> Result<Status, ClientError> {
        let reply = self
            .proxy
            .call_future("GetStatus", None, gio::DBusCallFlags::NONE, CALL_TIMEOUT_MS)
            .await
            .map_err(|error| ClientError(error.to_string()))?;
        decode_status(&reply).ok_or_else(|| ClientError("malformed status".to_string()))
    }

    pub async fn invoke(&self, action: Action) -> Result<(), ClientError> {
        let arguments = (action.to_string(),).to_variant();
        self.proxy
            .call_future(
                "Invoke",
                Some(&arguments),
                gio::DBusCallFlags::NONE,
                CALL_TIMEOUT_MS,
            )
            .await
            .map(|_| ())
            .map_err(|error| ClientError(error.to_string()))
    }

    pub async fn get_history(&self) -> Result<Vec<HistoryEntry>, ClientError> {
        let reply = self
            .proxy
            .call_future(
                "GetHistory",
                None,
                gio::DBusCallFlags::NONE,
                CALL_TIMEOUT_MS,
            )
            .await
            .map_err(|error| ClientError(error.to_string()))?;
        let text: String = reply
            .child_value(0)
            .get()
            .ok_or_else(|| ClientError("malformed history".to_string()))?;
        serde_json::from_str(&text).map_err(|error| ClientError(error.to_string()))
    }

    pub async fn choose(&self, path: &str, configuration: &str) -> Result<(), ClientError> {
        let arguments = (path.to_string(), configuration.to_string()).to_variant();
        self.proxy
            .call_future(
                "Choose",
                Some(&arguments),
                gio::DBusCallFlags::NONE,
                CALL_TIMEOUT_MS,
            )
            .await
            .map(|_| ())
            .map_err(|error| ClientError(error.to_string()))
    }
}

fn decode_status(variant: &glib::Variant) -> Option<Status> {
    let text: String = variant.child_value(0).get()?;
    serde_json::from_str(&text).ok()
}
