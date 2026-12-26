#![forbid(unsafe_code)]

mod helper;
mod home;

use std::path::PathBuf;

pub use flake_updater_contracts::activation::ActivationReport;
pub use home::{HomeCommand, run_home};

#[derive(Debug)]
pub enum ActivationError {
    NoAgent(String),
    Refused(String),
    Unavailable(String),
}

impl std::fmt::Display for ActivationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ActivationError::NoAgent(message)
            | ActivationError::Refused(message)
            | ActivationError::Unavailable(message) => f.write_str(message),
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
            Activator::Home { .. } => {
                home::spawn_roll_back(operation_id, failed_operation_id).await
            }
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
