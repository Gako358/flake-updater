use flake_updater_contracts::activation::ActivationReport;
use flake_updater_contracts::names::{HELPER_NAME, HELPER_PATH};

use crate::ActivationError;

const TEXT_NO_AGENT: &str = "No password dialog is available in this session. Start a polkit authentication agent and try again.";
const TEXT_NOT_AUTHORIZED: &str = "You are not allowed to install system updates.";
const TEXT_BUSY: &str = "Another update is already running.";

async fn proxy() -> Result<zbus::Proxy<'static>, ActivationError> {
    let connection = zbus::Connection::system()
        .await
        .map_err(|error| ActivationError::Unavailable(error.to_string()))?;
    zbus::Proxy::new(&connection, HELPER_NAME, HELPER_PATH, HELPER_NAME)
        .await
        .map_err(|error| ActivationError::Unavailable(error.to_string()))
}

fn error_suffix(name: &str) -> &str {
    name.strip_prefix(HELPER_NAME)
        .and_then(|rest| rest.strip_prefix(".Error."))
        .unwrap_or(name)
}

fn is_helper_error(error: &zbus::Error, suffix: &str) -> bool {
    matches!(error, zbus::Error::MethodError(name, ..) if error_suffix(name.as_str()) == suffix)
}

fn map_error(error: zbus::Error) -> ActivationError {
    let zbus::Error::MethodError(name, detail, _) = error else {
        return ActivationError::Unavailable(error.to_string());
    };
    let fallback = |default: &str| {
        detail
            .clone()
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| default.to_string())
    };
    match error_suffix(name.as_str()) {
        "NoAgent" => ActivationError::NoAgent(fallback(TEXT_NO_AGENT)),
        "NotAuthorized" => ActivationError::Refused(fallback(TEXT_NOT_AUTHORIZED)),
        "Busy" => ActivationError::Refused(fallback(TEXT_BUSY)),
        // The fixed text always wins here, regardless of what detail the helper sent.
        "NoRollBack" => ActivationError::NoRollBack(crate::TEXT_NO_ROLLBACK.to_string()),
        _ => ActivationError::Unavailable(fallback(name.as_str())),
    }
}

pub(crate) async fn activate(operation_id: &str, toplevel: &str) -> Result<(), ActivationError> {
    let proxy = proxy().await?;
    proxy
        .call::<_, _, ()>("Activate", &(operation_id, toplevel))
        .await
        .map_err(map_error)
}

pub(crate) async fn activate_at_boot(
    operation_id: &str,
    toplevel: &str,
) -> Result<(), ActivationError> {
    let proxy = proxy().await?;
    proxy
        .call::<_, _, ()>("ActivateAtBoot", &(operation_id, toplevel))
        .await
        .map_err(map_error)
}

pub(crate) async fn roll_back(
    operation_id: &str,
    failed_operation_id: &str,
) -> Result<(), ActivationError> {
    let proxy = proxy().await?;
    proxy
        .call::<_, _, ()>("RollBack", &(operation_id, failed_operation_id))
        .await
        .map_err(map_error)
}

pub(crate) async fn clean(operation_id: &str, keep: u32) -> Result<bool, ActivationError> {
    let proxy = proxy().await?;
    match proxy.call::<_, _, ()>("Clean", &(operation_id, keep)).await {
        Ok(()) => Ok(true),
        Err(error) if is_helper_error(&error, "NothingToDo") => Ok(false),
        Err(error) => Err(map_error(error)),
    }
}

pub(crate) async fn report(
    operation_id: &str,
) -> Result<Option<ActivationReport>, ActivationError> {
    let proxy = proxy().await?;
    match proxy
        .call::<_, _, String>("GetOperation", &(operation_id,))
        .await
    {
        Ok(json) => serde_json::from_str(&json)
            .map(Some)
            .map_err(|error| ActivationError::Unavailable(error.to_string())),
        Err(error) if is_helper_error(&error, "UnknownOperation") => Ok(None),
        Err(error) => Err(map_error(error)),
    }
}

#[cfg(test)]
mod tests {
    use zbus::names::OwnedErrorName;

    use super::*;

    fn method_error(name: &str, detail: Option<&str>) -> zbus::Error {
        // The `Message` field is only needed to construct the variant; its contents are never
        // inspected by `map_error`/`is_helper_error`.
        let message = zbus::Message::method_call("/", "Ping")
            .unwrap()
            .destination("org.example")
            .unwrap()
            .build(&())
            .unwrap();
        zbus::Error::MethodError(
            OwnedErrorName::try_from(name).unwrap(),
            detail.map(str::to_string),
            message,
        )
    }

    #[test]
    fn no_agent_uses_the_plan_text_when_the_helper_sends_none() {
        let error = method_error(&format!("{HELPER_NAME}.Error.NoAgent"), None);
        match map_error(error) {
            ActivationError::NoAgent(message) => assert_eq!(message, TEXT_NO_AGENT),
            other => panic!("expected NoAgent, got {other:?}"),
        }
    }

    #[test]
    fn not_authorized_keeps_the_helper_message_when_present() {
        let error = method_error(
            &format!("{HELPER_NAME}.Error.NotAuthorized"),
            Some("The password dialog was cancelled."),
        );
        match map_error(error) {
            ActivationError::Refused(message) => {
                assert_eq!(message, "The password dialog was cancelled.");
            }
            other => panic!("expected Refused, got {other:?}"),
        }
    }

    #[test]
    fn busy_maps_to_refused_with_the_plan_text() {
        let error = method_error(&format!("{HELPER_NAME}.Error.Busy"), None);
        match map_error(error) {
            ActivationError::Refused(message) => assert_eq!(message, TEXT_BUSY),
            other => panic!("expected Refused, got {other:?}"),
        }
    }

    #[test]
    fn no_roll_back_uses_the_fixed_text_even_when_the_helper_sends_a_different_detail() {
        let error = method_error(
            &format!("{HELPER_NAME}.Error.NoRollBack"),
            Some("the system was changed in another way"),
        );
        match map_error(error) {
            ActivationError::NoRollBack(message) => {
                assert_eq!(message, crate::TEXT_NO_ROLLBACK);
            }
            other => panic!("expected NoRollBack, got {other:?}"),
        }
    }

    #[test]
    fn unknown_errors_map_to_unavailable() {
        let error = method_error(&format!("{HELPER_NAME}.Error.Failed"), Some("boom"));
        match map_error(error) {
            ActivationError::Unavailable(message) => assert_eq!(message, "boom"),
            other => panic!("expected Unavailable, got {other:?}"),
        }
    }

    #[test]
    fn nothing_to_do_and_unknown_operation_are_recognised() {
        let nothing_to_do = method_error(&format!("{HELPER_NAME}.Error.NothingToDo"), None);
        assert!(is_helper_error(&nothing_to_do, "NothingToDo"));
        let unknown_operation =
            method_error(&format!("{HELPER_NAME}.Error.UnknownOperation"), None);
        assert!(is_helper_error(&unknown_operation, "UnknownOperation"));
    }
}
