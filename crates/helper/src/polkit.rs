//! polkit `CheckAuthorization` over the system bus. The decision logic is
//! pure ([`interpret`]) so it is unit testable without a live polkit
//! connection; only [`check`] makes the real D-Bus call.

use std::collections::HashMap;

use zbus::zvariant::Value;

const ALLOW_USER_INTERACTION: u32 = 1;
const AUTHORITY_SERVICE: &str = "org.freedesktop.PolicyKit1";
const AUTHORITY_PATH: &str = "/org/freedesktop/PolicyKit1/Authority";
const AUTHORITY_INTERFACE: &str = "org.freedesktop.PolicyKit1.Authority";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Authorized,
    /// `is_challenge` without a dialog: nothing is started, the check is
    /// never weakened to compensate.
    NoAgent,
    /// The agent's dialog was dismissed by the user.
    Dismissed,
    Denied,
}

type RawResult = Result<(bool, bool, HashMap<String, String>), String>;

fn interpret(result: &RawResult) -> Outcome {
    match result {
        Ok((true, _, _)) => Outcome::Authorized,
        Ok((false, true, _)) => Outcome::NoAgent,
        // A dismissed dialog is `(false, false, ...)` with a
        // "polkit.dismissed" key in the details map, not a call error.
        Ok((false, false, details)) if details.contains_key("polkit.dismissed") => {
            Outcome::Dismissed
        }
        Ok((false, false, _)) => Outcome::Denied,
        Err(_) => Outcome::Denied,
    }
}

pub(crate) async fn check(
    connection: &zbus::Connection,
    sender: &str,
    action_id: &str,
    details: &[(&str, &str)],
) -> Outcome {
    let subject_details: HashMap<&str, Value<'_>> = HashMap::from([("name", Value::from(sender))]);
    let subject = ("system-bus-name", subject_details);
    let details_map: HashMap<&str, &str> = details.iter().copied().collect();
    let result = connection
        .call_method(
            Some(AUTHORITY_SERVICE),
            AUTHORITY_PATH,
            Some(AUTHORITY_INTERFACE),
            "CheckAuthorization",
            &(subject, action_id, details_map, ALLOW_USER_INTERACTION, ""),
        )
        .await
        .and_then(|message| {
            message
                .body()
                .deserialize::<(bool, bool, HashMap<String, String>)>()
        })
        .map_err(|error| error.to_string());
    interpret(&result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(authorized: bool, challenge: bool) -> RawResult {
        Ok((authorized, challenge, HashMap::new()))
    }

    #[test]
    fn authorized_wins_regardless_of_challenge() {
        assert_eq!(interpret(&ok(true, false)), Outcome::Authorized);
        assert_eq!(interpret(&ok(true, true)), Outcome::Authorized);
    }

    #[test]
    fn challenge_without_authorization_is_no_agent() {
        assert_eq!(interpret(&ok(false, true)), Outcome::NoAgent);
    }

    #[test]
    fn plain_denial_is_denied() {
        assert_eq!(interpret(&ok(false, false)), Outcome::Denied);
    }

    #[test]
    fn a_dismissed_dialog_is_reported_as_dismissed() {
        // The real shape polkit returns for a dismissed dialog: not
        // authorized, not a challenge, with "polkit.dismissed" in details.
        let result: RawResult = Ok((
            false,
            false,
            HashMap::from([("polkit.dismissed".to_string(), "1".to_string())]),
        ));
        assert_eq!(interpret(&result), Outcome::Dismissed);
    }

    #[test]
    fn any_other_call_error_is_denied() {
        let result: RawResult = Err("connection reset".to_string());
        assert_eq!(interpret(&result), Outcome::Denied);
    }
}
