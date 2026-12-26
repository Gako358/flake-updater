mod step;

pub use step::step;

use flake_updater_contracts::status::Action;

/// The action was not valid for the state at the time; the state is unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidAction(pub Action);

impl std::fmt::Display for InvalidAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid action: {}", self.0)
    }
}

impl std::error::Error for InvalidAction {}
