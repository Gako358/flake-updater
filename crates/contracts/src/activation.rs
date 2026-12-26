use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivationKind {
    Activate,
    RollBack,
    Clean,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivationState {
    Running,
    Finished,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivationOutcome {
    Switched,
    SwitchedWithFailures,
    NextBoot,
    Cleaned,
    Failed,
}

/// For `Clean`: `toplevel` is the profile's toplevel, `message` is the current step while running.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActivationReport {
    pub operation_id: String,
    pub uid: u32,
    pub kind: ActivationKind,
    pub state: ActivationState,
    pub outcome: Option<ActivationOutcome>,
    pub exit_code: Option<i32>,
    pub toplevel: String,
    pub previous_toplevel: Option<String>,
    pub profile_changed: bool,
    pub message: Option<String>,
    pub failed_units: Vec<String>,
    pub log: Vec<String>,
    #[serde(default)]
    pub removed: u32,
    #[serde(default)]
    pub freed: Option<String>,
}

pub fn valid_operation_id(id: &str) -> bool {
    id.len() == 32
        && id
            .chars()
            .all(|c| c.is_ascii_digit() || (c.is_ascii_lowercase() && c.is_ascii_hexdigit()))
}

pub fn parse_failed_units(log: &str) -> Vec<String> {
    const PREFIXES: [&str; 2] = [
        "warning: the following units failed:",
        "warning: the following user units failed:",
    ];
    let mut units = Vec::new();
    for line in log.lines() {
        let line = line.trim();
        for prefix in PREFIXES {
            if let Some(rest) = line.strip_prefix(prefix) {
                units.extend(
                    rest.split(',')
                        .map(str::trim)
                        .filter(|unit| !unit.is_empty())
                        .map(str::to_string),
                );
            }
        }
    }
    units
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_operation_id_accepts_32_lowercase_hex_chars() {
        assert!(valid_operation_id("0123456789abcdef0123456789abcdef"));
    }

    #[test]
    fn valid_operation_id_rejects_uppercase_wrong_length_and_non_hex() {
        assert!(!valid_operation_id("0123456789ABCDEF0123456789abcdef"));
        assert!(!valid_operation_id("0123456789abcdef"));
        assert!(!valid_operation_id("gggggggggggggggggggggggggggggggg"));
    }

    #[test]
    fn parse_failed_units_reads_system_and_user_warnings() {
        let log = "building...\nwarning: the following units failed: a.service, b.service\nok\n\
                    warning: the following user units failed: c.service\n";
        assert_eq!(
            parse_failed_units(log),
            vec![
                "a.service".to_string(),
                "b.service".to_string(),
                "c.service".to_string()
            ]
        );
    }

    #[test]
    fn parse_failed_units_is_empty_without_a_warning() {
        assert_eq!(
            parse_failed_units("building...\nok\n"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn activation_report_json_shape_round_trips() {
        let report = ActivationReport {
            operation_id: "0123456789abcdef0123456789abcdef".to_string(),
            uid: 1000,
            kind: ActivationKind::Activate,
            state: ActivationState::Finished,
            outcome: Some(ActivationOutcome::Switched),
            exit_code: Some(0),
            toplevel: "/nix/store/abc-nixos-system".to_string(),
            previous_toplevel: None,
            profile_changed: true,
            message: None,
            failed_units: Vec::new(),
            log: Vec::new(),
            removed: 0,
            freed: None,
        };
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("\"kind\":\"activate\""));
        assert!(json.contains("\"outcome\":\"switched\""));
        let read_back: ActivationReport = serde_json::from_str(&json).unwrap();
        assert_eq!(read_back, report);
    }

    #[test]
    fn activation_report_removed_and_freed_default_when_absent() {
        let json = r#"{
            "operation_id":"0123456789abcdef0123456789abcdef","uid":0,"kind":"clean","state":"finished",
            "outcome":"cleaned","exit_code":0,"toplevel":"/nix/store/abc","previous_toplevel":null,
            "profile_changed":false,"message":null,"failed_units":[],"log":[]
        }"#;
        let report: ActivationReport = serde_json::from_str(json).unwrap();
        assert_eq!(report.removed, 0);
        assert_eq!(report.freed, None);
    }
}
