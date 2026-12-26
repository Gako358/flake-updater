use std::path::PathBuf;

use serde::{Deserialize, Serialize};

fn default_interval() -> u32 {
    240
}

fn default_keep() -> u32 {
    3
}

fn default_review_updates() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TargetKind {
    Nixos,
    HomeManager,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Ui {
    #[default]
    Auto,
    Gtk,
    Panel,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub kind: TargetKind,
    #[serde(default)]
    pub configuration: Option<String>,
    #[serde(default)]
    pub host_name: Option<String>,
    #[serde(default)]
    pub remote: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub checkout: Option<PathBuf>,
    #[serde(default)]
    pub flake_dir: Option<String>,
    #[serde(default = "default_interval")]
    pub interval_minutes: u32,
    #[serde(default)]
    pub ui: Ui,
    #[serde(default = "default_keep")]
    pub keep_generations: u32,
    #[serde(default = "default_review_updates")]
    pub review_updates: bool,
}

#[derive(Debug)]
pub struct ConfigError(pub String);

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

impl Config {
    pub fn from_json(text: &str) -> Result<Config, ConfigError> {
        let config: Config =
            serde_json::from_str(text).map_err(|error| ConfigError(error.to_string()))?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<(), ConfigError> {
        if let Some(configuration) = &self.configuration
            && !valid_configuration(configuration)
        {
            return Err(ConfigError(format!(
                "invalid configuration: {configuration}"
            )));
        }
        if self.host_name.as_deref().is_some_and(str::is_empty) {
            return Err(ConfigError("host_name must not be empty".to_string()));
        }
        if let Some(checkout) = &self.checkout
            && !checkout.is_absolute()
        {
            return Err(ConfigError("checkout must be absolute".to_string()));
        }
        if let Some(remote) = &self.remote
            && !valid_option_token(remote)
        {
            return Err(ConfigError(format!("invalid remote: {remote}")));
        }
        if let Some(branch) = &self.branch
            && !valid_option_token(branch)
        {
            return Err(ConfigError(format!("invalid branch: {branch}")));
        }
        if let Some(flake_dir) = &self.flake_dir
            && !valid_flake_dir(flake_dir)
        {
            return Err(ConfigError(format!("invalid flake_dir: {flake_dir}")));
        }
        if !(5..=10080).contains(&self.interval_minutes) {
            return Err(ConfigError(
                "interval_minutes must be 5 to 10080".to_string(),
            ));
        }
        if !(2..=99).contains(&self.keep_generations) {
            return Err(ConfigError("keep_generations must be 2 to 99".to_string()));
        }
        Ok(())
    }

    /// `checkout` or `remote` is set: the target is fixed and setup asks no question.
    pub fn preset(&self) -> bool {
        self.checkout.is_some() || self.remote.is_some()
    }

    /// Same preset flag, and every option the config sets equals the matching selection field.
    pub fn accepts(&self, selection: &Selection) -> bool {
        if self.preset() != selection.preset {
            return false;
        }
        if self.checkout.is_some() && self.checkout != selection.checkout {
            return false;
        }
        if self.remote.is_some() && self.remote != selection.remote {
            return false;
        }
        if let Some(branch) = &self.branch
            && branch != &selection.branch
        {
            return false;
        }
        if self.flake_dir.is_some() && self.flake_dir != selection.flake_dir {
            return false;
        }
        if let Some(configuration) = &self.configuration
            && configuration != &selection.configuration
        {
            return false;
        }
        if self.preset()
            && self.configuration.is_none()
            && let Some(host_name) = &self.host_name
            && host_name != &selection.configuration
        {
            return false;
        }
        true
    }
}

/// What the updater follows, saved in `State`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Selection {
    pub checkout: Option<PathBuf>,
    pub remote: Option<String>,
    pub branch: String,
    pub flake_dir: Option<String>,
    pub configuration: String,
    pub preset: bool,
}

pub fn valid_configuration(name: &str) -> bool {
    !name.is_empty() && !name.contains(['"', '\\', '$']) && !name.chars().any(char::is_control)
}

fn valid_option_token(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && !value.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn valid_flake_dir(value: &str) -> bool {
    valid_option_token(value)
        && !PathBuf::from(value).is_absolute()
        && !value.split('/').any(|segment| segment == "..")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_kind_is_required() {
        let config = Config::from_json(r#"{"kind":"nixos"}"#).unwrap();
        assert_eq!(config.kind, TargetKind::Nixos);
        assert_eq!(config.interval_minutes, 240);
        assert_eq!(config.keep_generations, 3);
        assert_eq!(config.ui, Ui::Auto);
        assert!(config.review_updates);
        assert!(!config.preset());
    }

    #[test]
    fn review_updates_defaults_to_true_and_can_be_turned_off() {
        let config = Config::from_json(r#"{"kind":"nixos"}"#).unwrap();
        assert!(config.review_updates);
        let config = Config::from_json(r#"{"kind":"nixos","review_updates":false}"#).unwrap();
        assert!(!config.review_updates);
    }

    #[test]
    fn preset_is_true_with_checkout_or_remote() {
        assert!(
            Config::from_json(r#"{"kind":"nixos","checkout":"/etc/nixos"}"#)
                .unwrap()
                .preset()
        );
        assert!(
            Config::from_json(r#"{"kind":"nixos","remote":"origin"}"#)
                .unwrap()
                .preset()
        );
    }

    #[test]
    fn unknown_fields_are_rejected() {
        assert!(Config::from_json(r#"{"kind":"nixos","bogus":true}"#).is_err());
    }

    #[test]
    fn empty_host_name_counts_as_missing() {
        assert!(Config::from_json(r#"{"kind":"nixos","host_name":""}"#).is_err());
    }

    #[test]
    fn relative_checkout_is_rejected() {
        assert!(Config::from_json(r#"{"kind":"nixos","checkout":"etc/nixos"}"#).is_err());
    }

    #[test]
    fn remote_branch_and_flake_dir_reject_leading_dash_and_whitespace() {
        assert!(Config::from_json(r#"{"kind":"nixos","remote":"-origin"}"#).is_err());
        assert!(Config::from_json(r#"{"kind":"nixos","branch":"main oops"}"#).is_err());
        assert!(Config::from_json(r#"{"kind":"nixos","flake_dir":"a b"}"#).is_err());
    }

    #[test]
    fn flake_dir_must_be_relative_without_dot_dot() {
        assert!(Config::from_json(r#"{"kind":"nixos","flake_dir":"/absolute"}"#).is_err());
        assert!(Config::from_json(r#"{"kind":"nixos","flake_dir":"a/../b"}"#).is_err());
        assert!(Config::from_json(r#"{"kind":"nixos","flake_dir":"nested/dir"}"#).is_ok());
    }

    #[test]
    fn interval_and_keep_generations_bounds() {
        assert!(Config::from_json(r#"{"kind":"nixos","interval_minutes":4}"#).is_err());
        assert!(Config::from_json(r#"{"kind":"nixos","interval_minutes":10081}"#).is_err());
        assert!(Config::from_json(r#"{"kind":"nixos","keep_generations":1}"#).is_err());
        assert!(Config::from_json(r#"{"kind":"nixos","keep_generations":100}"#).is_err());
    }

    #[test]
    fn configuration_rejects_quotes_backslash_dollar_and_control_characters() {
        assert!(!valid_configuration(""));
        assert!(!valid_configuration("a\"b"));
        assert!(!valid_configuration("a\\b"));
        assert!(!valid_configuration("a$b"));
        assert!(!valid_configuration("a\nb"));
        assert!(valid_configuration("my-host"));
    }

    fn base_selection() -> Selection {
        Selection {
            checkout: None,
            remote: None,
            branch: "main".to_string(),
            flake_dir: None,
            configuration: "my-host".to_string(),
            preset: false,
        }
    }

    #[test]
    fn accepts_checks_the_preset_flag() {
        let config = Config::from_json(r#"{"kind":"nixos"}"#).unwrap();
        let mut selection = base_selection();
        assert!(config.accepts(&selection));
        selection.preset = true;
        assert!(!config.accepts(&selection));
    }

    #[test]
    fn accepts_checks_every_set_option() {
        let config =
            Config::from_json(r#"{"kind":"nixos","branch":"main","configuration":"my-host"}"#)
                .unwrap();
        assert!(config.accepts(&base_selection()));

        let mut wrong_branch = base_selection();
        wrong_branch.branch = "develop".to_string();
        assert!(!config.accepts(&wrong_branch));

        let mut wrong_configuration = base_selection();
        wrong_configuration.configuration = "other-host".to_string();
        assert!(!config.accepts(&wrong_configuration));

        let preset_config =
            Config::from_json(r#"{"kind":"nixos","checkout":"/etc/nixos"}"#).unwrap();
        let mut preset_selection = base_selection();
        preset_selection.preset = true;
        preset_selection.checkout = Some(PathBuf::from("/etc/nixos"));
        assert!(preset_config.accepts(&preset_selection));
        preset_selection.checkout = Some(PathBuf::from("/other"));
        assert!(!preset_config.accepts(&preset_selection));

        let remote_config = Config::from_json(r#"{"kind":"nixos","remote":"origin"}"#).unwrap();
        let mut remote_selection = base_selection();
        remote_selection.preset = true;
        remote_selection.remote = Some("origin".to_string());
        assert!(remote_config.accepts(&remote_selection));
        remote_selection.remote = Some("upstream".to_string());
        assert!(!remote_config.accepts(&remote_selection));

        let flake_dir_config =
            Config::from_json(r#"{"kind":"nixos","flake_dir":"nested"}"#).unwrap();
        let mut flake_dir_selection = base_selection();
        flake_dir_selection.flake_dir = Some("nested".to_string());
        assert!(flake_dir_config.accepts(&flake_dir_selection));
        flake_dir_selection.flake_dir = Some("other".to_string());
        assert!(!flake_dir_config.accepts(&flake_dir_selection));
    }

    #[test]
    fn a_preset_follows_the_host_name_unless_a_configuration_is_set() {
        let preset =
            Config::from_json(r#"{"kind":"nixos","checkout":"/etc/nixos","host_name":"my-host"}"#)
                .unwrap();
        let mut selection = base_selection();
        selection.preset = true;
        selection.checkout = Some(PathBuf::from("/etc/nixos"));
        selection.configuration = "my-host".to_string();
        assert!(preset.accepts(&selection));

        selection.configuration = "other-host".to_string();
        assert!(!preset.accepts(&selection));

        let preset_with_configuration = Config::from_json(
            r#"{"kind":"nixos","checkout":"/etc/nixos","host_name":"my-host","configuration":"other-host"}"#,
        )
        .unwrap();
        let mut explicit_selection = base_selection();
        explicit_selection.preset = true;
        explicit_selection.checkout = Some(PathBuf::from("/etc/nixos"));
        explicit_selection.configuration = "other-host".to_string();
        assert!(preset_with_configuration.accepts(&explicit_selection));
    }
}
