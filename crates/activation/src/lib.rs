#![forbid(unsafe_code)]

mod helper;
mod home;

use std::path::PathBuf;

pub use flake_updater_contracts::activation::ActivationReport;
pub use home::{HomeCommand, run_home};

/// The helper's `NoRollBack` error and the Home Manager refusal both use this text,
/// regardless of what either side's own detail message says.
pub(crate) const TEXT_NO_ROLLBACK: &str = "The roll back is no longer available.";

#[derive(Debug)]
pub enum ActivationError {
    NoAgent(String),
    Refused(String),
    Unavailable(String),
    NoRollBack(String),
}

impl std::fmt::Display for ActivationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ActivationError::NoAgent(message)
            | ActivationError::Refused(message)
            | ActivationError::Unavailable(message)
            | ActivationError::NoRollBack(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ActivationError {}

#[derive(Debug, Clone)]
pub enum Activator {
    System,
    Home { state_dir: PathBuf },
}

impl Activator {
    /// Returns once started.
    pub async fn activate(
        &self,
        operation_id: &str,
        toplevel: &str,
    ) -> Result<(), ActivationError> {
        match self {
            Activator::System => helper::activate(operation_id, toplevel).await,
            Activator::Home { .. } => home::spawn_activate(operation_id, toplevel).await,
        }
    }

    pub async fn roll_back(
        &self,
        operation_id: &str,
        failed_operation_id: &str,
    ) -> Result<(), ActivationError> {
        match self {
            Activator::System => helper::roll_back(operation_id, failed_operation_id).await,
            Activator::Home { state_dir } => {
                home::spawn_roll_back(state_dir, operation_id, failed_operation_id).await
            }
        }
    }

    /// NixOS only; `Activator::Home` has no boot-time install, since Home Manager has no
    /// boot menu entry to set.
    pub async fn activate_at_boot(
        &self,
        operation_id: &str,
        toplevel: &str,
    ) -> Result<(), ActivationError> {
        match self {
            Activator::System => helper::activate_at_boot(operation_id, toplevel).await,
            Activator::Home { .. } => Err(ActivationError::Unavailable(
                "Home Manager cannot install at the next boot.".to_string(),
            )),
        }
    }

    /// `false`: nothing to remove.
    pub async fn clean(&self, operation_id: &str, keep: u32) -> Result<bool, ActivationError> {
        match self {
            Activator::System => helper::clean(operation_id, keep).await,
            Activator::Home { state_dir } => home::spawn_clean(state_dir, operation_id, keep).await,
        }
    }

    pub async fn report(
        &self,
        operation_id: &str,
    ) -> Result<Option<ActivationReport>, ActivationError> {
        match self {
            Activator::System => helper::report(operation_id).await,
            Activator::Home { state_dir } => home::read_report(state_dir, operation_id),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn activate_at_boot_on_home_is_unavailable() {
        let activator = Activator::Home {
            state_dir: PathBuf::from("/tmp/flake-updater-activation-test"),
        };
        let operation_id = "0".repeat(32);
        match activator
            .activate_at_boot(&operation_id, "/nix/store/x")
            .await
        {
            Err(ActivationError::Unavailable(message)) => {
                assert_eq!(message, "Home Manager cannot install at the next boot.");
            }
            other => panic!("expected Unavailable, got {other:?}"),
        }
    }
}
