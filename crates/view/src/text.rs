use flake_updater_contracts::config::TargetKind;
use flake_updater_contracts::state::{LocalChanges, OperationKind, State, StatusInfo};
use flake_updater_contracts::status::{Action, Blocker, CleanupResult, FailureStage, Phase};

pub const NO_AGENT_REFUSAL: &str = "No password dialog is available in this session. Start a polkit authentication agent and try again.";
pub const PASSWORD_NEEDED_MESSAGE: &str =
    "No password dialog is running in this session. Choose Continue and type your password here.";
pub const UNKNOWN_REVISION_MESSAGE: &str = "The running system matches no known commit. Install the newest version once, and new commits are found from then on. Changes that are not on the remote are replaced.";
pub const CHOOSE_GENERATION_TOOLTIP: &str =
    "Lets you choose which generation to restore. Nothing is changed until you choose one.";
pub const METERED_DETAIL: &str = "Metered connection.";

pub fn battery_detail(percent: Option<u8>) -> String {
    match percent {
        Some(percent) => format!("On battery, {percent}%."),
        None => "On battery.".to_string(),
    }
}

pub fn plural_word(n: u32, word: &str) -> String {
    if n == 1 {
        word.to_string()
    } else {
        format!("{word}s")
    }
}

pub fn blocker_sentence(blocker: &Blocker, branch: &str) -> String {
    match blocker {
        Blocker::NotARepository { path } => format!("{path} is not a git repository."),
        Blocker::WrongBranch { current, .. } => {
            let current = current.clone().unwrap_or_else(|| "no branch".to_string());
            format!("The checkout is on {current}, not on {branch}.")
        }
        Blocker::UncommittedChanges { count, .. } => format!(
            "The checkout has {count} uncommitted {}.",
            plural_word(*count, "change")
        ),
        Blocker::UnpushedCommits { count } => format!(
            "The checkout has {count} {} that are not on the remote.",
            plural_word(*count, "commit")
        ),
        Blocker::MergeRefused { message } => message.clone(),
    }
}

pub fn local_changes_detail(local: &LocalChanges) -> String {
    let mut parts = Vec::new();
    if local.changed > 0 {
        parts.push(format!(
            "{} uncommitted {}",
            local.changed,
            plural_word(local.changed, "change")
        ));
    }
    if local.unpushed > 0 {
        parts.push(format!(
            "{} unpushed {}",
            local.unpushed,
            plural_word(local.unpushed, "commit")
        ));
    }
    format!("Your checkout has {}.", parts.join(" and "))
}

pub fn untracked_detail(count: u32) -> String {
    format!("Files that git does not track are left out ({count}). Add them with git add.")
}

pub fn tested_detail(passed: bool) -> &'static str {
    if passed {
        "These changes passed the test."
    } else {
        "Warning: these changes have not passed the test."
    }
}

fn configuration_phrase(kind: TargetKind) -> &'static str {
    match kind {
        TargetKind::Nixos => "NixOS configuration",
        TargetKind::HomeManager => "Home Manager configuration",
    }
}

pub fn looking_for_text(kind: TargetKind) -> String {
    format!("Looking for your {}.", configuration_phrase(kind))
}

pub fn choose_folder_text(kind: TargetKind) -> String {
    format!(
        "Choose the folder with your {}.",
        configuration_phrase(kind)
    )
}

pub fn pick_configuration_message(name: &str) -> String {
    format!("This flake has no configuration called {name}. Choose the one for this computer.")
}

pub fn generations_detail(total: u32) -> String {
    format!(
        "You have {total} generation{}.",
        if total == 1 { "" } else { "s" }
    )
}

pub fn last_cleanup_detail(result: &CleanupResult) -> String {
    let generations = format!(
        "{} generation{}",
        result.removed,
        if result.removed == 1 { "" } else { "s" }
    );
    match &result.freed {
        Some(freed) => format!("Removed {generations}, freed {freed}."),
        None => format!("Removed {generations}."),
    }
}

pub fn cleanup_choice_text(keep: u32, remove: u32, total: u32) -> String {
    format!(
        "Keep {keep}, remove {remove} of {total} generation{}",
        if total == 1 { "" } else { "s" }
    )
}

pub fn cleanup_note(kind: TargetKind) -> String {
    let base = "Also deletes unused packages from the Nix store. This cannot be undone.";
    match kind {
        TargetKind::Nixos => format!("{base} You will be asked for your password twice."),
        TargetKind::HomeManager => base.to_string(),
    }
}

pub fn password_needed(state: &State) -> bool {
    state.failure.as_ref().is_some_and(|failure| {
        state.password_agent
            && matches!(
                failure.stage,
                FailureStage::Clean | FailureStage::Authorize | FailureStage::RollBack
            )
            && failure.message == NO_AGENT_REFUSAL
    })
}

fn has_checkout(state: &State) -> bool {
    state
        .selection
        .as_ref()
        .is_some_and(|selection| selection.checkout.is_some())
}

pub(crate) fn operation_kind(state: &State) -> OperationKind {
    state
        .operation
        .as_ref()
        .map(|operation| operation.kind)
        .unwrap_or_default()
}

pub(crate) fn restored_generation(state: &State) -> Option<u32> {
    state
        .operation
        .as_ref()
        .and_then(|operation| operation.generation)
}

fn roll_back_undoes_update(state: &State) -> bool {
    let undone = if state.phase == Phase::Failed {
        state.operation.as_ref()
    } else {
        state.rollback.as_ref()
    };
    undone.is_none_or(|operation| {
        operation.kind == OperationKind::Update && operation.generation.is_none()
    })
}

fn retry_tooltip(state: &State, info: &StatusInfo) -> String {
    if password_needed(state) {
        return "Asks for your password here, then tries again.".to_string();
    }
    let Some(failure) = state.failure.as_ref() else {
        return "Tries again.".to_string();
    };
    match failure.stage {
        FailureStage::Prepare | FailureStage::Build => match operation_kind(state) {
            OperationKind::Test => "Runs the test again. Nothing is installed.".to_string(),
            OperationKind::Update if info.review => {
                "Tries to build the update again. Nothing is installed until you confirm."
                    .to_string()
            }
            OperationKind::Update => match info.kind {
                TargetKind::Nixos => {
                    "Tries to build and install the update again. Asks for your password before installing."
                        .to_string()
                }
                TargetKind::HomeManager => {
                    "Tries to build and install the update again.".to_string()
                }
            },
            OperationKind::Switch => match info.kind {
                TargetKind::Nixos => {
                    "Tries to build and install your local changes again. Asks for your password before installing."
                        .to_string()
                }
                TargetKind::HomeManager => {
                    "Tries to build and install your local changes again.".to_string()
                }
            },
        },
        FailureStage::Authorize | FailureStage::Activate => {
            let at_boot = state
                .operation
                .as_ref()
                .is_some_and(|operation| operation.at_boot);
            if let Some(generation) = restored_generation(state) {
                match info.kind {
                    TargetKind::Nixos => format!(
                        "Tries to restore generation {generation} again and asks for your password."
                    ),
                    TargetKind::HomeManager => {
                        format!("Tries to restore generation {generation} again.")
                    }
                }
            } else if at_boot {
                "Tries again to install the new version for the next restart. Asks for your password."
                    .to_string()
            } else {
                match info.kind {
                    TargetKind::Nixos => {
                        "Tries to install again and asks for your password.".to_string()
                    }
                    TargetKind::HomeManager => "Tries to install again.".to_string(),
                }
            }
        }
        FailureStage::RollBack => match info.kind {
            TargetKind::Nixos => {
                "Tries to restore the previous system again and asks for your password."
                    .to_string()
            }
            TargetKind::HomeManager => "Tries to restore the previous system again.".to_string(),
        },
        FailureStage::Clean => {
            let then_update = state
                .cleanup_run
                .as_ref()
                .is_some_and(|run| run.then_update);
            match (then_update, info.review, info.kind) {
                (true, true, TargetKind::Nixos) => {
                    "Tries the clean-up again and asks for your password. The update is then built, and nothing is installed until you confirm."
                        .to_string()
                }
                (true, true, TargetKind::HomeManager) => {
                    "Tries the clean-up again, then builds the update. Nothing is installed until you confirm."
                        .to_string()
                }
                (true, false, TargetKind::Nixos) => {
                    "Tries the clean-up again, then builds and installs the update. Asks for your password."
                        .to_string()
                }
                (true, false, TargetKind::HomeManager) => {
                    "Tries the clean-up again, then builds and installs the update.".to_string()
                }
                (false, _, TargetKind::Nixos) => {
                    "Tries the clean-up again and asks for your password. This cannot be undone."
                        .to_string()
                }
                (false, _, TargetKind::HomeManager) => {
                    "Tries the clean-up again. This cannot be undone.".to_string()
                }
            }
        }
    }
}

/// `offers_restart` is true when the same view has an `Action::Restart`
/// button.
pub fn button_tooltip(
    action: Action,
    state: &State,
    info: &StatusInfo,
    offers_restart: bool,
) -> String {
    match action {
        Action::Check => match state.phase {
            Phase::Blocked => {
                "Checks your checkout and the remote again. Nothing is installed.".to_string()
            }
            Phase::Setup if info.preset => {
                "Reads your configuration again, then looks for updates. Nothing is installed."
                    .to_string()
            }
            _ => "Looks for new commits on the remote now. Nothing is installed.".to_string(),
        },
        Action::Update => match (info.review, has_checkout(state)) {
            (true, false) => {
                "Builds the new version so you can review it. Nothing is installed until you confirm."
                    .to_string()
            }
            (true, true) => {
                "Brings your checkout up to date and builds the new version. Nothing is installed until you confirm."
                    .to_string()
            }
            (false, false) => match info.kind {
                TargetKind::Nixos => {
                    "Builds and installs the new version. Asks for your password before installing."
                        .to_string()
                }
                TargetKind::HomeManager => "Builds and installs the new version.".to_string(),
            },
            (false, true) => match info.kind {
                TargetKind::Nixos => {
                    "Brings your checkout up to date, then builds and installs the new version. Asks for your password before installing."
                        .to_string()
                }
                TargetKind::HomeManager => {
                    "Brings your checkout up to date, then builds and installs the new version."
                        .to_string()
                }
            },
        },
        Action::Install => match info.kind {
            TargetKind::Nixos if info.restart_after_install => {
                "Installs the new version and asks for your password. A restart is needed to finish."
                    .to_string()
            }
            TargetKind::Nixos => "Installs the new version and asks for your password.".to_string(),
            TargetKind::HomeManager => "Installs the new version now.".to_string(),
        },
        Action::InstallAtBoot => {
            "Installs the new version for the next restart and asks for your password. The running system is not changed."
                .to_string()
        }
        Action::Later1h => {
            "Closes this window and asks again in 1 hour. Nothing is installed.".to_string()
        }
        Action::Later4h => {
            "Closes this window and asks again in 4 hours. Nothing is installed.".to_string()
        }
        Action::LaterTomorrow => {
            "Closes this window and asks again tomorrow at 09:00. Nothing is installed."
                .to_string()
        }
        Action::Test => "Runs the flake checks and builds your local changes. Nothing is installed.".to_string(),
        Action::Switch => match info.kind {
            TargetKind::Nixos => {
                "Builds your local changes and installs them without a review. Asks for your password."
                    .to_string()
            }
            TargetKind::HomeManager => {
                "Builds your local changes and installs them without a review.".to_string()
            }
        },
        Action::Cancel => {
            if operation_kind(state) == OperationKind::Test {
                "Stops the test. Nothing is installed.".to_string()
            } else {
                "Stops the build. Nothing is installed.".to_string()
            }
        }
        Action::Setup => {
            if state.phase == Phase::Setup {
                "Searches for folders again so you can choose another one.".to_string()
            } else {
                "Lets you choose another folder. The current one is kept until you do."
                    .to_string()
            }
        }
        Action::Hide => {
            if info.preset {
                "Closes this window.".to_string()
            } else {
                "Closes this window. You can finish the setup later.".to_string()
            }
        }
        Action::Restart => "Restarts the computer right away. Save your work first.".to_string(),
        Action::Close => {
            if offers_restart {
                "Closes this window without restarting. You can restart yourself at any time."
                    .to_string()
            } else {
                "Closes this window.".to_string()
            }
        }
        Action::RollBack => match (roll_back_undoes_update(state), info.kind) {
            (true, TargetKind::Nixos) => {
                "Restores the previous system and asks for your password. The undone update is not offered again."
                    .to_string()
            }
            (true, TargetKind::HomeManager) => {
                "Restores the previous system right away. The undone update is not offered again."
                    .to_string()
            }
            (false, TargetKind::Nixos) => {
                "Restores the previous system and asks for your password.".to_string()
            }
            (false, TargetKind::HomeManager) => {
                "Restores the previous system right away.".to_string()
            }
        },
        Action::RollBackTo(generation) => match info.kind {
            TargetKind::Nixos => {
                format!("Restores generation {generation} and asks for your password.")
            }
            TargetKind::HomeManager => format!("Restores generation {generation} right away."),
        },
        Action::SkipClean => {
            if info.review {
                "Skips the clean-up and builds the update. Nothing is installed until you confirm."
                    .to_string()
            } else {
                match info.kind {
                    TargetKind::Nixos => {
                        "Skips the clean-up, then builds and installs the update. Asks for your password."
                            .to_string()
                    }
                    TargetKind::HomeManager => {
                        "Skips the clean-up, then builds and installs the update.".to_string()
                    }
                }
            }
        }
        Action::Retry => retry_tooltip(state, info),
        Action::Show | Action::Clean(_) | Action::UpdateClean(_) => String::new(),
    }
}
