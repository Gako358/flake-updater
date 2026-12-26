use flake_updater_contracts::config::TargetKind;
use flake_updater_contracts::state::LocalChanges;
use flake_updater_contracts::status::{Blocker, CleanupResult};

pub const NO_AGENT_REFUSAL: &str = "No password dialog is available in this session. Start a polkit authentication agent and try again.";
pub const PASSWORD_NEEDED_MESSAGE: &str =
    "No password dialog is running in this session. Choose Continue and type your password here.";
pub const UNKNOWN_REVISION_MESSAGE: &str = "The running system matches no known commit. Install the newest version once, and new commits are found from then on. Changes that are not on the remote are replaced.";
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
