mod text;

pub use text::NO_AGENT_REFUSAL;

use flake_updater_contracts::conditions::Conditions;
use flake_updater_contracts::config::TargetKind;
use flake_updater_contracts::state::{OperationKind, SetupState, State, StatusInfo};
use flake_updater_contracts::status::{
    Action, Button, ButtonStyle, Cleanup, CleanupChoice, FailureStage, Phase, Relation,
    RollBackChoice, STATUS_SCHEMA, Setup, SetupChoice, SetupInput, Status, View,
};

pub fn status(state: &State, info: &StatusInfo) -> Status {
    let cleanup = build_cleanup(state, info);
    let (mut view, setup) = match state.phase {
        Phase::Setup if info.preset => (preset_view(state), None),
        Phase::Setup => {
            let (view, setup) = setup_view_and_data(state, info);
            (view, Some(setup))
        }
        Phase::Idle => (idle_view(state, info), None),
        Phase::Available if state.ready => (ready_view(state, info), None),
        Phase::Available => (available_view(state, info, &cleanup), None),
        // `State.phase` never actually becomes `Ready` (only `Status.phase`
        // does, computed below); kept here only so the match is exhaustive.
        Phase::Ready => (available_view(state, info, &cleanup), None),
        Phase::Blocked => (blocked_view(state), None),
        Phase::Cleaning => (cleaning_view(state), None),
        Phase::Preparing => (updating_view(state, false), None),
        Phase::Building => (updating_view(state, true), None),
        Phase::Activating => (activating_view(state), None),
        Phase::RollingBack => (rolling_back_view(), None),
        Phase::Done => (done_view(state), None),
        Phase::Failed => (failed_view(state), None),
    };
    if !state.ready
        && state.checking
        && matches!(state.phase, Phase::Idle | Phase::Available | Phase::Blocked)
    {
        view.title = "Checking for updates".to_string();
    }
    let offers_restart = view
        .buttons
        .iter()
        .any(|button| button.action == Action::Restart);
    for button in &mut view.buttons {
        button.tooltip = text::button_tooltip(button.action, state, info, offers_restart);
    }
    let mut roll_back_choices = Vec::new();
    if let Some(button) = view
        .buttons
        .iter_mut()
        .find(|button| button.action == Action::RollBack)
    {
        roll_back_choices = build_roll_back_choices(state, info);
        if !roll_back_choices.is_empty() {
            button.tooltip = text::CHOOSE_GENERATION_TOOLTIP.to_string();
        }
    }
    let phase = if state.ready {
        Phase::Ready
    } else {
        state.phase
    };

    Status {
        schema: STATUS_SCHEMA,
        version: info.version.clone(),
        phase,
        popup: state.popup,
        view,
        relation: state.relation,
        running: state.running.clone(),
        remote_revision: state.target.as_ref().map(|target| target.revision.clone()),
        commits: state
            .target
            .as_ref()
            .map(|target| target.commits.clone())
            .unwrap_or_default(),
        commits_total: state
            .target
            .as_ref()
            .map(|target| target.commits_total)
            .unwrap_or(0),
        blocker: state.blocker.clone(),
        failure: state.failure.clone(),
        summary: state
            .operation
            .as_ref()
            .and_then(|operation| operation.summary.clone()),
        restart_required: state.restart_required,
        checking: state.checking,
        awaiting_password: state.awaiting_password,
        password_agent: state.password_agent,
        focus: state.focus,
        last_check: state.last_check,
        last_check_error: state.last_check_error.clone(),
        next_check: Some(state.next_check),
        snoozed_until: state.snoozed_until,
        setup,
        cleanup,
        generations_total: state
            .generations
            .as_ref()
            .map(|generations| generations.generations.len() as u32),
        roll_back_choices,
        last_cleanup: state.last_cleanup.clone(),
    }
}

/// Empty unless there is more than one system to choose from.
fn build_roll_back_choices(state: &State, info: &StatusInfo) -> Vec<RollBackChoice> {
    let source = if state.phase == Phase::Failed {
        state.operation.as_ref()
    } else {
        state.rollback.as_ref()
    };
    let installed = source.and_then(|operation| operation.toplevel.as_deref());
    let restorable = state
        .generations
        .as_ref()
        .map(|set| set.restorable(installed))
        .unwrap_or_default();
    if restorable.len() < 2 {
        return Vec::new();
    }
    restorable
        .into_iter()
        .map(|generation| {
            let action = Action::RollBackTo(generation.number);
            RollBackChoice {
                action,
                generation: generation.number,
                created: generation.created,
                revision: state
                    .activations
                    .iter()
                    .rev()
                    .find(|record| record.toplevel == generation.toplevel)
                    .map(|record| record.revision.clone())
                    .filter(|revision| !revision.is_empty()),
                tooltip: text::button_tooltip(action, state, info, false),
            }
        })
        .collect()
}

fn button(action: Action, label: &str, style: ButtonStyle) -> Button {
    Button {
        action,
        label: label.to_string(),
        style,
        tooltip: String::new(),
    }
}

fn later_buttons() -> Vec<Button> {
    vec![
        button(Action::Later1h, "1 hour", ButtonStyle::Normal),
        button(Action::Later4h, "4 hours", ButtonStyle::Normal),
        button(Action::LaterTomorrow, "Tomorrow", ButtonStyle::Normal),
    ]
}

/// Battery first, then metered. Metered is left out next to the review's
/// own ready view, which has nothing left to download.
fn condition_warnings(conditions: &Conditions, include_metered: bool) -> Vec<String> {
    let mut warnings = Vec::new();
    if conditions.on_battery {
        warnings.push(text::battery_detail(conditions.battery_percent));
    }
    if include_metered && conditions.metered {
        warnings.push(text::METERED_DETAIL.to_string());
    }
    warnings
}

fn prepend_warnings(details: &mut Vec<String>, info: &StatusInfo, include_metered: bool) {
    let warnings = condition_warnings(&info.conditions, include_metered);
    if !warnings.is_empty() {
        details.splice(0..0, warnings);
    }
}

fn append_roll_back(buttons: &mut Vec<Button>, state: &State) {
    if state.rollback.is_some() {
        buttons.push(button(Action::RollBack, "Roll back", ButtonStyle::Normal));
    }
}

fn append_local_changes(view: &mut View, state: &State) {
    let Some(local) = &state.local else {
        return;
    };
    view.details.push(text::local_changes_detail(local));
    if local.untracked > 0 {
        view.details.push(text::untracked_detail(local.untracked));
    }
    let passed = state.tested.as_deref() == Some(local.tree.as_str());
    view.details.push(text::tested_detail(passed).to_string());
    view.buttons
        .push(button(Action::Test, "Test changes", ButtonStyle::Normal));
    view.buttons.push(button(
        Action::Switch,
        "Switch to changes",
        ButtonStyle::Normal,
    ));
}

fn follows_detail(state: &State) -> String {
    let selection = state.selection.as_ref();
    let branch = selection.map(|s| s.branch.as_str()).unwrap_or("");
    let location = selection
        .and_then(|s| {
            s.checkout
                .as_ref()
                .map(|path| path.display().to_string())
                .or_else(|| s.remote.clone())
        })
        .unwrap_or_default();
    let configuration = selection.map(|s| s.configuration.as_str()).unwrap_or("");
    format!("Follows {branch} in {location} for {configuration}.")
}

fn idle_view(state: &State, info: &StatusInfo) -> View {
    let mut view = if state.checking && state.last_check.is_none() {
        View {
            title: "Checking for updates".to_string(),
            message: "The first check can take a few minutes.".to_string(),
            details: vec![follows_detail(state)],
            progress: None,
            buttons: vec![],
        }
    } else if matches!(
        state.relation,
        Relation::UnknownRevision | Relation::UnknownCommit
    ) && state.target.is_some()
    {
        let mut buttons = vec![
            button(
                Action::Update,
                "Install newest version",
                ButtonStyle::Primary,
            ),
            button(Action::Check, "Check now", ButtonStyle::Normal),
        ];
        if !info.preset {
            buttons.push(button(Action::Setup, "Change folder", ButtonStyle::Normal));
        }
        View {
            title: "Update detection is not ready yet".to_string(),
            message: text::UNKNOWN_REVISION_MESSAGE.to_string(),
            details: condition_warnings(&info.conditions, true),
            progress: None,
            buttons,
        }
    } else {
        idle_checked_view(state, info)
    };

    if let Some(result) = &state.last_cleanup {
        view.details.push(text::last_cleanup_detail(result));
    }
    append_roll_back(&mut view.buttons, state);
    append_local_changes(&mut view, state);
    view
}

fn idle_checked_view(state: &State, info: &StatusInfo) -> View {
    let last_check_detail = info
        .last_check_text
        .as_ref()
        .map(|when| format!("Last checked {when}."));
    let mut buttons = vec![button(Action::Check, "Check now", ButtonStyle::Normal)];
    if !info.preset {
        buttons.push(button(Action::Setup, "Change folder", ButtonStyle::Normal));
    }

    if let Some(error) = &state.last_check_error {
        let mut details = Vec::new();
        if let Some(detail) = &last_check_detail {
            details.push(detail.clone());
        }
        details.push(follows_detail(state));
        return View {
            title: "Could not check for updates".to_string(),
            message: error.clone(),
            details,
            progress: None,
            buttons,
        };
    }

    match state.relation {
        Relation::Behind => {
            let mut details = vec![follows_detail(state)];
            if state.target.is_some() {
                buttons.insert(
                    0,
                    button(Action::Update, "Update now", ButtonStyle::Primary),
                );
                prepend_warnings(&mut details, info, true);
            }
            View {
                title: "System update available".to_string(),
                message: last_check_detail.unwrap_or_default(),
                details,
                progress: None,
                buttons,
            }
        }
        Relation::Diverged => View {
            title: "System differs from the remote".to_string(),
            message: "The running system has changes that are not on the remote.".to_string(),
            details: vec![follows_detail(state)],
            progress: None,
            buttons,
        },
        Relation::Unchecked => View {
            title: "Not checked yet".to_string(),
            message: String::new(),
            details: vec![follows_detail(state)],
            progress: None,
            buttons,
        },
        Relation::UpToDate | Relation::UnknownRevision | Relation::UnknownCommit => View {
            title: "System is up to date".to_string(),
            message: last_check_detail.unwrap_or_default(),
            details: vec![follows_detail(state)],
            progress: None,
            buttons,
        },
    }
}

fn blocked_view(state: &State) -> View {
    let branch = state
        .selection
        .as_ref()
        .map(|s| s.branch.as_str())
        .unwrap_or("");
    let message = state
        .blocker
        .as_ref()
        .map(|blocker| text::blocker_sentence(blocker, branch))
        .unwrap_or_default();
    let mut buttons = vec![button(Action::Check, "Check again", ButtonStyle::Primary)];
    buttons.extend(later_buttons());
    let mut view = View {
        title: "Update is waiting for your checkout".to_string(),
        message,
        details: vec![],
        progress: None,
        buttons,
    };
    append_roll_back(&mut view.buttons, state);
    append_local_changes(&mut view, state);
    view
}

fn available_view(state: &State, info: &StatusInfo, cleanup: &Option<Cleanup>) -> View {
    let branch = state
        .selection
        .as_ref()
        .map(|s| s.branch.as_str())
        .unwrap_or("");
    let total = state
        .target
        .as_ref()
        .map(|target| target.commits_total)
        .unwrap_or(0);
    let message = format!(
        "{total} new {} on {branch}.",
        text::plural_word(total, "commit")
    );
    let mut details: Vec<String> = state
        .target
        .as_ref()
        .map(|target| {
            target
                .commits
                .iter()
                .take(5)
                .map(|c| c.subject.clone())
                .collect()
        })
        .unwrap_or_default();
    if let Some(cleanup) = cleanup {
        details.push(text::generations_detail(cleanup.total));
    }
    prepend_warnings(&mut details, info, true);
    let mut buttons = vec![button(Action::Update, "Update now", ButtonStyle::Primary)];
    buttons.extend(later_buttons());
    let mut view = View {
        title: "System update available".to_string(),
        message,
        details,
        progress: None,
        buttons,
    };
    append_roll_back(&mut view.buttons, state);
    append_local_changes(&mut view, state);
    view
}

fn ready_view(state: &State, info: &StatusInfo) -> View {
    let mut details = condition_warnings(&info.conditions, false);
    if info.kind == TargetKind::Nixos {
        let restart_text = if info.restart_after_install {
            "A restart is needed to finish this update."
        } else {
            "No restart is needed."
        };
        details.push(restart_text.to_string());
    }
    let mut buttons = vec![button(Action::Install, "Install now", ButtonStyle::Primary)];
    if info.kind == TargetKind::Nixos {
        buttons.push(button(
            Action::InstallAtBoot,
            "Install at next boot",
            ButtonStyle::Normal,
        ));
    }
    buttons.extend(later_buttons());
    append_roll_back(&mut buttons, state);
    let mut view = View {
        title: "Ready to install".to_string(),
        message: "The update is built. Nothing is installed yet.".to_string(),
        details,
        progress: None,
        buttons,
    };
    append_local_changes(&mut view, state);
    view
}

fn cleaning_view(state: &State) -> View {
    let step = state
        .progress
        .as_ref()
        .map(|progress| progress.text.clone())
        .unwrap_or_default();
    let message = if state.awaiting_password {
        "Waiting for your password".to_string()
    } else {
        format!("{step} You can close this window. The update continues.")
    };
    View {
        title: "Cleaning up".to_string(),
        message,
        details: vec![],
        progress: state.progress.clone(),
        buttons: vec![],
    }
}

fn updating_view(state: &State, building: bool) -> View {
    let step = state
        .progress
        .as_ref()
        .map(|progress| progress.text.clone())
        .unwrap_or_default();
    let (title, continues) = match text::operation_kind(state) {
        OperationKind::Test => ("Testing your changes", "test"),
        OperationKind::Switch => ("Switching to your changes", "switch"),
        OperationKind::Update => ("Updating", "update"),
    };
    let message = format!("{step} You can close this window. The {continues} continues.");
    let buttons = if building {
        vec![button(Action::Cancel, "Cancel", ButtonStyle::Normal)]
    } else {
        vec![]
    };
    View {
        title: title.to_string(),
        message,
        details: vec![],
        progress: state.progress.clone(),
        buttons,
    }
}

fn activating_view(state: &State) -> View {
    let generation = text::restored_generation(state);
    let message = if state.awaiting_password {
        "Waiting for your password".to_string()
    } else if let Some(generation) = generation {
        format!("Restoring generation {generation}")
    } else {
        "Switching to the new system".to_string()
    };
    let title = if generation.is_some() {
        "Rolling back"
    } else if text::operation_kind(state) == OperationKind::Switch {
        "Switching to your changes"
    } else {
        "Updating"
    };
    View {
        title: title.to_string(),
        message,
        details: vec![],
        progress: None,
        buttons: vec![],
    }
}

fn rolling_back_view() -> View {
    View {
        title: "Rolling back".to_string(),
        message: "Restoring the previous system".to_string(),
        details: vec![],
        progress: None,
        buttons: vec![],
    }
}

fn done_view(state: &State) -> View {
    let rolled_back = state
        .operation
        .as_ref()
        .map(|operation| operation.rolled_back)
        .unwrap_or(false);
    let is_switch = text::operation_kind(state) == OperationKind::Switch;
    let generation = text::restored_generation(state);

    if rolled_back {
        if state.restart_required {
            return View {
                title: "Restart to finish the roll back".to_string(),
                message: "The previous system is used after a restart.".to_string(),
                details: vec![],
                progress: None,
                buttons: vec![
                    button(Action::Restart, "Restart now", ButtonStyle::Primary),
                    button(Action::Close, "Later", ButtonStyle::Normal),
                ],
            };
        }
        let message = if let Some(generation) = generation {
            format!("Generation {generation} is no longer installed.")
        } else if is_switch {
            "Your local changes are no longer installed.".to_string()
        } else {
            "This update will not be offered again.".to_string()
        };
        return View {
            title: "Previous system restored".to_string(),
            message,
            details: vec![],
            progress: None,
            buttons: vec![button(Action::Close, "Close", ButtonStyle::Normal)],
        };
    }

    if text::operation_kind(state) == OperationKind::Test {
        let mut details = Vec::new();
        if let Some(local) = &state.local
            && Some(local.tree.as_str()) != state.tested.as_deref()
        {
            details.push(text::tested_detail(false).to_string());
        }
        return View {
            title: "Test passed".to_string(),
            message: "The checks passed and the system was built. Nothing was installed."
                .to_string(),
            details,
            progress: None,
            buttons: vec![
                button(Action::Switch, "Switch to changes", ButtonStyle::Primary),
                button(Action::Close, "Close", ButtonStyle::Normal),
            ],
        };
    }

    if state.restart_required {
        let message = if let Some(generation) = generation {
            format!("Generation {generation} is fully in use after a restart.")
        } else if state.pending_boot.is_some() {
            if is_switch {
                "The changes take effect after a restart.".to_string()
            } else {
                "This update takes effect after a restart.".to_string()
            }
        } else {
            "The new kernel is used after a restart.".to_string()
        };
        let title = if generation.is_some() {
            "Restart to finish the roll back"
        } else if is_switch {
            "Restart to finish the switch"
        } else {
            "Restart to finish the update"
        };
        let mut buttons = vec![
            button(Action::Restart, "Restart now", ButtonStyle::Primary),
            button(Action::Close, "Later", ButtonStyle::Normal),
        ];
        append_roll_back(&mut buttons, state);
        return View {
            title: title.to_string(),
            message,
            details: vec![],
            progress: None,
            buttons,
        };
    }

    let failed_units = state
        .operation
        .as_ref()
        .and_then(|operation| operation.summary.as_ref())
        .map(|summary| summary.failed_units.len() as u32)
        .unwrap_or(0);
    let message = if failed_units > 0 {
        format!(
            "{}, but {failed_units} {} failed.",
            if generation.is_some() {
                "Restored"
            } else {
                "Installed"
            },
            text::plural_word(failed_units, "service")
        )
    } else if generation.is_some() {
        "The system you chose is installed again.".to_string()
    } else if is_switch {
        "The system now runs your local changes.".to_string()
    } else {
        "Everything is up to date.".to_string()
    };
    let mut buttons = vec![button(Action::Close, "Close", ButtonStyle::Primary)];
    append_roll_back(&mut buttons, state);
    let title = if let Some(generation) = generation {
        format!("Generation {generation} restored")
    } else if is_switch {
        "Changes installed".to_string()
    } else {
        "Update installed".to_string()
    };
    View {
        title,
        message,
        details: vec![],
        progress: None,
        buttons,
    }
}

fn failed_view(state: &State) -> View {
    let default_title = match text::operation_kind(state) {
        _ if text::restored_generation(state).is_some() => "Roll back failed",
        OperationKind::Test => "Test failed",
        OperationKind::Switch => "Switch failed",
        OperationKind::Update => "Update failed",
    };

    let Some(failure) = state.failure.as_ref() else {
        return View {
            title: default_title.to_string(),
            message: String::new(),
            details: vec![],
            progress: None,
            buttons: vec![
                button(Action::Retry, "Retry", ButtonStyle::Primary),
                button(Action::Close, "Close", ButtonStyle::Normal),
            ],
        };
    };

    if text::password_needed(state) {
        return View {
            title: "Password needed".to_string(),
            message: text::PASSWORD_NEEDED_MESSAGE.to_string(),
            details: vec![],
            progress: None,
            buttons: vec![
                button(Action::Retry, "Continue", ButtonStyle::Primary),
                button(Action::Close, "Close", ButtonStyle::Normal),
            ],
        };
    }

    if failure.stage == FailureStage::Clean {
        let then_update = state
            .cleanup_run
            .as_ref()
            .map(|run| run.then_update)
            .unwrap_or(false);
        let message = if failure.message.is_empty() {
            "The clean-up was cancelled. Nothing was removed.".to_string()
        } else {
            failure.message.clone()
        };
        let mut buttons = vec![button(Action::Retry, "Retry", ButtonStyle::Primary)];
        if then_update {
            buttons.push(button(
                Action::SkipClean,
                "Update without clean-up",
                ButtonStyle::Normal,
            ));
        }
        buttons.push(button(Action::Close, "Close", ButtonStyle::Normal));
        return View {
            title: "Clean-up failed".to_string(),
            message,
            details: vec![],
            progress: None,
            buttons,
        };
    }

    let roll_back_available = state
        .operation
        .as_ref()
        .map(|operation| operation.roll_back_available)
        .unwrap_or(false);
    let message = if failure.stage == FailureStage::Build {
        format!("{} Your system was not changed.", failure.message)
    } else if !roll_back_available {
        format!("{} Nothing was changed.", failure.message)
    } else {
        failure.message.clone()
    };
    let title = if failure.stage == FailureStage::RollBack {
        "Roll back failed"
    } else {
        default_title
    };
    let mut buttons = Vec::new();
    if failure.stage != FailureStage::RollBack || roll_back_available {
        buttons.push(button(Action::Retry, "Retry", ButtonStyle::Primary));
    }
    let roll_back_offered = roll_back_available
        && matches!(
            failure.stage,
            FailureStage::Activate | FailureStage::Authorize
        );
    if roll_back_offered {
        buttons.push(button(Action::RollBack, "Roll back", ButtonStyle::Normal));
    }
    buttons.push(button(Action::Close, "Close", ButtonStyle::Normal));
    View {
        title: title.to_string(),
        message,
        details: vec![],
        progress: None,
        buttons,
    }
}

fn folder_or_config_choices(setup: &SetupState) -> (Vec<SetupChoice>, Option<SetupInput>) {
    if !setup.configurations.is_empty() {
        let choices = setup
            .configurations
            .iter()
            .map(|name| SetupChoice {
                path: setup.path.clone(),
                configuration: name.clone(),
                label: name.clone(),
                tooltip: "Follows this configuration for updates. Nothing is installed."
                    .to_string(),
            })
            .collect();
        (choices, None)
    } else {
        let choices = setup
            .folders
            .iter()
            .map(|folder| SetupChoice {
                path: folder.clone(),
                configuration: String::new(),
                label: folder.clone(),
                tooltip: "Checks this folder and follows it if it is valid. Nothing is installed."
                    .to_string(),
            })
            .collect();
        let input = Some(SetupInput {
            label: "Folder".to_string(),
            submit: "Use this folder".to_string(),
            browse: "Browse".to_string(),
            submit_tooltip:
                "Checks the folder you entered and follows it if it is valid. Nothing is installed."
                    .to_string(),
            browse_tooltip: "Opens a window where you can pick a folder.".to_string(),
        });
        (choices, input)
    }
}

fn setup_view_and_data(state: &State, info: &StatusInfo) -> (View, Setup) {
    let setup = &state.setup;
    let title = "Set up system updates".to_string();
    let (choices, input) = folder_or_config_choices(setup);

    if let Some(error) = &setup.error {
        let buttons = vec![button(Action::Hide, "Not now", ButtonStyle::Normal)];
        let view = View {
            title,
            message: error.clone(),
            details: vec![],
            progress: None,
            buttons,
        };
        return (
            view,
            Setup {
                choices,
                input,
                busy: setup.busy,
            },
        );
    }

    if !setup.configurations.is_empty() {
        let buttons = vec![
            button(Action::Setup, "Choose another folder", ButtonStyle::Normal),
            button(Action::Hide, "Not now", ButtonStyle::Normal),
        ];
        let view = View {
            title,
            message: text::pick_configuration_message(&info.name),
            details: vec![],
            progress: None,
            buttons,
        };
        return (
            view,
            Setup {
                choices,
                input,
                busy: setup.busy,
            },
        );
    }

    if setup.busy {
        let message = if setup.path.is_empty() {
            text::looking_for_text(info.kind)
        } else {
            format!("Checking {}.", setup.path)
        };
        let buttons = if setup.path.is_empty() {
            vec![button(Action::Hide, "Not now", ButtonStyle::Normal)]
        } else {
            vec![]
        };
        let view = View {
            title,
            message,
            details: vec![],
            progress: None,
            buttons,
        };
        return (
            view,
            Setup {
                choices,
                input,
                busy: true,
            },
        );
    }

    let message = if setup.folders.is_empty() {
        "No configuration was found. Enter the folder with your flake.nix.".to_string()
    } else {
        text::choose_folder_text(info.kind)
    };
    let view = View {
        title,
        message,
        details: vec![],
        progress: None,
        buttons: vec![button(Action::Hide, "Not now", ButtonStyle::Normal)],
    };
    (
        view,
        Setup {
            choices,
            input,
            busy: false,
        },
    )
}

fn preset_view(state: &State) -> View {
    if state.setup.busy {
        return View {
            title: "Starting".to_string(),
            message: "Reading your configuration.".to_string(),
            details: vec![],
            progress: None,
            buttons: vec![button(Action::Hide, "Close", ButtonStyle::Normal)],
        };
    }
    if let Some(error) = &state.setup.error {
        return View {
            title: "Could not read your configuration".to_string(),
            message: error.clone(),
            details: vec![],
            progress: None,
            buttons: vec![
                button(Action::Check, "Check again", ButtonStyle::Primary),
                button(Action::Hide, "Close", ButtonStyle::Normal),
            ],
        };
    }
    View {
        title: "Could not check for updates".to_string(),
        message: state.last_check_error.clone().unwrap_or_default(),
        details: vec![],
        progress: None,
        buttons: vec![
            button(Action::Check, "Check again", ButtonStyle::Primary),
            button(Action::Hide, "Close", ButtonStyle::Normal),
        ],
    }
}

fn build_cleanup(state: &State, info: &StatusInfo) -> Option<Cleanup> {
    if state.phase != Phase::Available || state.ready {
        return None;
    }
    let generations = state.generations.as_ref()?;
    let keep = info.keep_generations;
    if generations.removable(keep).is_empty() {
        return None;
    }
    let total = generations.generations.len() as u32;
    let choices: Vec<CleanupChoice> = (2..=99u32)
        .filter_map(|candidate| {
            let remove = generations.removable(candidate).len() as u32;
            if remove > 0 {
                Some(CleanupChoice {
                    keep: candidate,
                    remove,
                    text: text::cleanup_choice_text(candidate, remove, total),
                })
            } else {
                None
            }
        })
        .collect();
    Some(Cleanup {
        total,
        keep,
        label: "Clean up first".to_string(),
        note: text::cleanup_note(info.kind),
        choices,
        tooltip:
            "Removes old generations and unused packages before the update. This cannot be undone."
                .to_string(),
    })
}
