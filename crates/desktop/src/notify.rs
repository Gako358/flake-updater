use std::collections::HashMap;

use futures_util::StreamExt;
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinHandle;

const SERVICE: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const INTERFACE: &str = "org.freedesktop.Notifications";
const APP_NAME: &str = "flake-updater";

/// `ActivationToken(id, token)` is a non-standard but widely implemented (e.g. COSMIC)
/// extension, sent before `ActionInvoked` for the same id.
#[derive(Debug, Clone, PartialEq, Eq)]
enum RawEvent {
    Token { id: u32, token: String },
    Action { id: u32, action: String },
    Closed { id: u32 },
}

/// Servers send `ActionInvoked` and `NotificationClosed` right after each other, so reading
/// them from separate streams via `tokio::select!` can pick whichever happened to be polled
/// first and lose a click (or a token) that truly arrived earlier on the wire. Reading every
/// signal from one ordered stream and dispatching on the member name here keeps arrival order.
fn event_from_message(message: &zbus::Message) -> Option<RawEvent> {
    match message.header().member()?.as_str() {
        "ActionInvoked" => {
            let (id, action) = message.body().deserialize::<(u32, String)>().ok()?;
            Some(RawEvent::Action { id, action })
        }
        "ActivationToken" => {
            let (id, token) = message.body().deserialize::<(u32, String)>().ok()?;
            Some(RawEvent::Token { id, token })
        }
        "NotificationClosed" => {
            let (id, _reason) = message.body().deserialize::<(u32, u32)>().ok()?;
            Some(RawEvent::Closed { id })
        }
        _ => None,
    }
}

/// Decides the outcome of one raw signal for the notification `current_id` is waiting on.
/// `token` accumulates the latest `ActivationToken` seen for that id. `None` means "keep
/// waiting"; `Some(_)` is the final result of `Notifier::clicked`.
fn handle_event(
    current_id: u32,
    token: &mut Option<String>,
    event: RawEvent,
) -> Option<Option<String>> {
    match event {
        RawEvent::Token { id, token: value } if id == current_id => {
            *token = Some(value);
            None
        }
        RawEvent::Action { id, action }
            if id == current_id && (action == "default" || action == "open") =>
        {
            Some(Some(token.clone().unwrap_or_default()))
        }
        RawEvent::Closed { id } if id == current_id => Some(None),
        _ => None,
    }
}

pub struct Notifier {
    proxy: zbus::Proxy<'static>,
    id: Mutex<Option<u32>>,
    events: Mutex<mpsc::UnboundedReceiver<RawEvent>>,
    forwarder: JoinHandle<()>,
}

impl Notifier {
    pub async fn new(session: &zbus::Connection) -> zbus::Result<Notifier> {
        let proxy = zbus::Proxy::new(session, SERVICE, PATH, INTERFACE).await?;
        // Subscribed here, before any `show()`, so a click that happens right after `show()`
        // returns is already on the channel by the time `clicked()` reads it.
        let mut signals = proxy.receive_all_signals().await?;

        let (sender, receiver) = mpsc::unbounded_channel();
        let forwarder = tokio::spawn(async move {
            while let Some(message) = signals.next().await {
                let Some(event) = event_from_message(&message) else {
                    continue;
                };
                if sender.send(event).is_err() {
                    break;
                }
            }
        });

        Ok(Notifier {
            proxy,
            id: Mutex::new(None),
            events: Mutex::new(receiver),
            forwarder,
        })
    }

    /// Replaces the previous notification, if any.
    pub async fn show(&self, title: &str, body: &str) -> zbus::Result<()> {
        let mut guard = self.id.lock().await;
        let replaces = guard.unwrap_or(0);
        let actions: [&str; 4] = ["default", "", "open", "Open"];
        let hints: HashMap<&str, zbus::zvariant::Value<'_>> = HashMap::new();
        let id: u32 = self
            .proxy
            .call(
                "Notify",
                &(
                    APP_NAME,
                    replaces,
                    "",
                    title,
                    body,
                    actions.as_slice(),
                    hints,
                    0_i32,
                ),
            )
            .await?;
        *guard = Some(id);
        Ok(())
    }

    pub async fn close(&self) -> zbus::Result<()> {
        let mut guard = self.id.lock().await;
        if let Some(id) = guard.take() {
            self.proxy
                .call::<_, _, ()>("CloseNotification", &(id,))
                .await?;
        }
        Ok(())
    }

    /// Waits; `Some(activation token or "")`.
    pub async fn clicked(&self) -> Option<String> {
        let current_id = (*self.id.lock().await)?;
        let mut token: Option<String> = None;
        let mut events = self.events.lock().await;
        loop {
            let event = events.recv().await?;
            if let Some(result) = handle_event(current_id, &mut token, event) {
                return result;
            }
        }
    }
}

impl Drop for Notifier {
    fn drop(&mut self) {
        self.forwarder.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signal_with_string(member: &str, id: u32, text: String) -> zbus::Message {
        zbus::Message::signal(PATH, INTERFACE, member)
            .unwrap()
            .build(&(id, text))
            .unwrap()
    }

    fn signal_with_u32(member: &str, id: u32, value: u32) -> zbus::Message {
        zbus::Message::signal(PATH, INTERFACE, member)
            .unwrap()
            .build(&(id, value))
            .unwrap()
    }

    #[test]
    fn token_then_action_returns_the_token() {
        let mut token = None;
        assert_eq!(
            handle_event(
                1,
                &mut token,
                RawEvent::Token {
                    id: 1,
                    token: "tok-123".to_string()
                }
            ),
            None
        );
        assert_eq!(token.as_deref(), Some("tok-123"));
        assert_eq!(
            handle_event(
                1,
                &mut token,
                RawEvent::Action {
                    id: 1,
                    action: "default".to_string()
                }
            ),
            Some(Some("tok-123".to_string()))
        );
    }

    #[test]
    fn action_without_a_token_returns_an_empty_string() {
        let mut token = None;
        assert_eq!(
            handle_event(
                1,
                &mut token,
                RawEvent::Action {
                    id: 1,
                    action: "open".to_string()
                }
            ),
            Some(Some(String::new()))
        );
    }

    #[test]
    fn a_signal_for_another_id_is_ignored() {
        let mut token = None;
        assert_eq!(
            handle_event(
                1,
                &mut token,
                RawEvent::Token {
                    id: 2,
                    token: "other".to_string()
                }
            ),
            None
        );
        assert_eq!(token, None, "the token for a different id is not kept");
        assert_eq!(
            handle_event(
                1,
                &mut token,
                RawEvent::Action {
                    id: 2,
                    action: "default".to_string()
                }
            ),
            None,
            "an action for a different id never resolves clicked()"
        );
    }

    #[test]
    fn a_closed_notification_gives_none() {
        let mut token = None;
        assert_eq!(
            handle_event(1, &mut token, RawEvent::Closed { id: 1 }),
            Some(None)
        );
    }

    #[test]
    fn event_from_message_recognizes_every_signal_many_times_in_a_row() {
        for round in 0..200u32 {
            let token_text = format!("tok-{round}");
            let action_text = if round % 2 == 0 { "default" } else { "open" };

            let token = signal_with_string("ActivationToken", round, token_text.clone());
            assert_eq!(
                event_from_message(&token),
                Some(RawEvent::Token {
                    id: round,
                    token: token_text.clone()
                })
            );

            let action = signal_with_string("ActionInvoked", round, action_text.to_string());
            assert_eq!(
                event_from_message(&action),
                Some(RawEvent::Action {
                    id: round,
                    action: action_text.to_string()
                })
            );

            let closed = signal_with_u32("NotificationClosed", round, 1);
            assert_eq!(
                event_from_message(&closed),
                Some(RawEvent::Closed { id: round })
            );
        }
    }

    /// One ordered stream means a token and an action that were sent back to back are always
    /// read in that order, so the click is never lost to a `NotificationClosed` that a racy
    /// `tokio::select!` across separate streams could otherwise have picked first.
    #[test]
    fn a_token_then_an_action_sent_back_to_back_is_never_lost_across_many_rounds() {
        for round in 0..200u32 {
            let token_text = format!("tok-{round}");
            let messages = [
                signal_with_string("ActivationToken", round, token_text.clone()),
                signal_with_string("ActionInvoked", round, "default".to_string()),
            ];

            let mut token = None;
            let mut resolved = None;
            for message in &messages {
                let event = event_from_message(message).expect("a recognized signal");
                if let Some(result) = handle_event(round, &mut token, event) {
                    resolved = Some(result);
                    break;
                }
            }
            assert_eq!(resolved, Some(Some(token_text)));
        }
    }

    /// The same guarantee for an action immediately followed by the notification closing:
    /// consumed in the order they were sent, the click wins, not the close.
    #[test]
    fn an_action_then_a_close_sent_back_to_back_still_resolves_to_the_click() {
        for round in 0..200u32 {
            let messages = [
                signal_with_string("ActionInvoked", round, "open".to_string()),
                signal_with_u32("NotificationClosed", round, 1),
            ];

            let mut token = None;
            let mut resolved = None;
            for message in &messages {
                let event = event_from_message(message).expect("a recognized signal");
                if let Some(result) = handle_event(round, &mut token, event) {
                    resolved = Some(result);
                    break;
                }
            }
            assert_eq!(resolved, Some(Some(String::new())));
        }
    }
}
