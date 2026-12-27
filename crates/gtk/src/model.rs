//! Pure UI logic, kept free of GTK types so it can be unit tested without a display.

use flake_updater_contracts::history::{self, HistoryEntry, HistoryResult};
use flake_updater_contracts::status::{
    Action, Button, ButtonStyle, ChangeKind, Cleanup, CleanupChoice, CleanupResult, ClosureDiff,
    Commit, PackageChange, Phase, Relation, Setup, SetupChoice, Status, Summary,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Accent,
    Success,
    Warning,
    Error,
    Busy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Badge {
    pub tone: Tone,
    pub icon: &'static str,
}

fn has_button(status: &Status, action: Action) -> bool {
    status
        .view
        .buttons
        .iter()
        .any(|button| button.action == action)
}

/// `Tone::Busy` is rendered as a spinner by `badge::StatusBadge`, so its icon
/// is never looked at.
const BUSY_ICON: &str = "";

/// First matching condition wins.
pub fn badge(status: &Status) -> Badge {
    let setup_busy = status.setup.as_ref().is_some_and(|setup| setup.busy);
    if status.phase == Phase::Setup && status.setup.is_none() && has_button(status, Action::Check) {
        return Badge {
            tone: Tone::Warning,
            icon: "dialog-warning-symbolic",
        };
    }
    if status.phase == Phase::Setup && (status.setup.is_none() || setup_busy) {
        return Badge {
            tone: Tone::Busy,
            icon: BUSY_ICON,
        };
    }
    if status.phase == Phase::Setup {
        return Badge {
            tone: Tone::Accent,
            icon: "folder-symbolic",
        };
    }
    if matches!(
        status.phase,
        Phase::Cleaning
            | Phase::Preparing
            | Phase::Building
            | Phase::Activating
            | Phase::RollingBack
    ) {
        return Badge {
            tone: Tone::Busy,
            icon: BUSY_ICON,
        };
    }
    if matches!(
        status.phase,
        Phase::Idle | Phase::Available | Phase::Blocked
    ) && status.checking
    {
        return Badge {
            tone: Tone::Busy,
            icon: BUSY_ICON,
        };
    }
    if status.phase == Phase::Ready {
        return Badge {
            tone: Tone::Accent,
            icon: "folder-download-symbolic",
        };
    }
    if status.phase == Phase::Available {
        return Badge {
            tone: Tone::Accent,
            icon: "folder-download-symbolic",
        };
    }
    if status.phase == Phase::Blocked {
        return Badge {
            tone: Tone::Warning,
            icon: "dialog-warning-symbolic",
        };
    }
    if status.phase == Phase::Failed && status.view.title == "Password needed" {
        return Badge {
            tone: Tone::Accent,
            icon: "dialog-password-symbolic",
        };
    }
    if status.phase == Phase::Failed {
        return Badge {
            tone: Tone::Error,
            icon: "dialog-error-symbolic",
        };
    }
    if status.phase == Phase::Done && has_button(status, Action::Restart) {
        return Badge {
            tone: Tone::Warning,
            icon: "view-refresh-symbolic",
        };
    }
    let has_failed_units = status
        .summary
        .as_ref()
        .is_some_and(|summary| !summary.failed_units.is_empty());
    if status.phase == Phase::Done
        && has_failed_units
        && status.view.title != "Previous system restored"
    {
        return Badge {
            tone: Tone::Warning,
            icon: "dialog-warning-symbolic",
        };
    }
    if status.phase == Phase::Done {
        return Badge {
            tone: Tone::Success,
            icon: "object-select-symbolic",
        };
    }
    if status.phase == Phase::Idle && status.last_check_error.is_some() {
        return Badge {
            tone: Tone::Warning,
            icon: "dialog-warning-symbolic",
        };
    }
    if status.phase == Phase::Idle && status.relation == Relation::UpToDate {
        return Badge {
            tone: Tone::Success,
            icon: "object-select-symbolic",
        };
    }
    if status.phase == Phase::Idle
        && matches!(
            status.relation,
            Relation::Behind | Relation::UnknownRevision | Relation::UnknownCommit
        )
    {
        return Badge {
            tone: Tone::Accent,
            icon: "folder-download-symbolic",
        };
    }
    // The only phase/relation combinations left are idle+diverged and idle+unchecked.
    Badge {
        tone: Tone::Accent,
        icon: "folder-download-symbolic",
    }
}

/// History entries: failed is error/cross, any failed service is
/// warning/warning, next_boot is accent/restart, everything else is
/// success/check.
pub fn history_badge(entry: &HistoryEntry) -> Badge {
    if entry.result == HistoryResult::Failed {
        return Badge {
            tone: Tone::Error,
            icon: "dialog-error-symbolic",
        };
    }
    if !entry.summary.failed_units.is_empty() {
        return Badge {
            tone: Tone::Warning,
            icon: "dialog-warning-symbolic",
        };
    }
    if entry.result == HistoryResult::NextBoot {
        return Badge {
            tone: Tone::Accent,
            icon: "view-refresh-symbolic",
        };
    }
    Badge {
        tone: Tone::Success,
        icon: "object-select-symbolic",
    }
}

/// The daemon stores and returns history oldest first; the dialog shows it
/// newest first.
pub fn newest_first(mut entries: Vec<HistoryEntry>) -> Vec<HistoryEntry> {
    entries.reverse();
    entries
}

#[derive(Debug, Clone, PartialEq)]
pub enum ButtonAction {
    Daemon(Action),
    ShowSummary,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DisplayAction {
    pub action: ButtonAction,
    pub label: String,
    pub style: ButtonStyle,
    pub tooltip: String,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct ActionGroups {
    pub primary: Option<DisplayAction>,
    pub main: Vec<DisplayAction>,
    pub later: Vec<DisplayAction>,
    pub local: Vec<DisplayAction>,
    pub footer: Vec<DisplayAction>,
}

fn is_later(action: Action) -> bool {
    matches!(
        action,
        Action::Later1h | Action::Later4h | Action::LaterTomorrow
    )
}

fn is_local(action: Action) -> bool {
    matches!(action, Action::Test | Action::Switch)
}

/// Groups the daemon's buttons for display: the first primary button is
/// pulled out on its own, `later-*` and `test`/`switch` each get their own
/// group, `setup` and an outside-`failed`/`done` `roll-back` go to the
/// footer, and everything left (plus a local `Show summary` once the phase
/// is done and a summary exists) is `main`.
pub fn group_actions(buttons: &[Button], phase: Phase, has_summary: bool) -> ActionGroups {
    let mut groups = ActionGroups::default();
    for button in buttons {
        let display = DisplayAction {
            action: ButtonAction::Daemon(button.action),
            label: button.label.clone(),
            style: button.style,
            tooltip: button.tooltip.clone(),
        };
        if groups.primary.is_none() && button.style == ButtonStyle::Primary {
            groups.primary = Some(display);
            continue;
        }
        let roll_back_in_footer =
            button.action == Action::RollBack && phase != Phase::Failed && phase != Phase::Done;
        if is_later(button.action) {
            groups.later.push(display);
        } else if is_local(button.action) {
            groups.local.push(display);
        } else if button.action == Action::Setup || roll_back_in_footer {
            groups.footer.push(display);
        } else {
            groups.main.push(display);
        }
    }
    if phase == Phase::Done && has_summary {
        groups.main.push(DisplayAction {
            action: ButtonAction::ShowSummary,
            label: "Show summary".to_string(),
            style: ButtonStyle::Normal,
            tooltip: "Shows or hides the details of this change.".to_string(),
        });
    }
    groups
}

/// Real text layout needs a live display, so this stands in for "does every
/// label fit next to another one": a character count a little above the
/// longest label actually shown two-up ("Install at next boot", 20 chars).
/// Above the limit, the row gets the whole line to itself instead.
const MAIN_COLUMN_LABEL_LIMIT: usize = 21;

pub fn main_labels_fit_two_columns(labels: &[&str]) -> bool {
    labels
        .iter()
        .all(|label| label.chars().count() <= MAIN_COLUMN_LABEL_LIMIT)
}

/// Warning lines are details that start with `On battery` or `Warning: `,
/// or equal `Metered connection.`; everything else is a plain detail.
/// Returns (warnings, rest).
pub fn split_details(details: &[String]) -> (Vec<String>, Vec<String>) {
    let mut warnings = Vec::new();
    let mut rest = Vec::new();
    for line in details {
        if line.starts_with("On battery")
            || line.starts_with("Warning: ")
            || line == "Metered connection."
        {
            warnings.push(line.clone());
        } else {
            rest.push(line.clone());
        }
    }
    (warnings, rest)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SummaryHead {
    pub counts: String,
    pub size: String,
    pub total: String,
}

fn package_counts(closure: Option<&ClosureDiff>) -> String {
    // No closure means no package data at all, not zero packages, so this
    // must not claim "no package changes".
    let Some(closure) = closure else {
        return String::new();
    };
    let mut changed = 0u32;
    let mut added = 0u32;
    let mut removed = 0u32;
    for package in &closure.packages {
        match package.kind {
            ChangeKind::Changed => changed += 1,
            ChangeKind::Added => added += 1,
            ChangeKind::Removed => removed += 1,
        }
    }
    let mut parts = Vec::new();
    if changed > 0 {
        parts.push(format!("{changed} changed"));
    }
    if added > 0 {
        parts.push(format!("{added} added"));
    }
    if removed > 0 {
        parts.push(format!("{removed} removed"));
    }
    if parts.is_empty() {
        "No package changes".to_string()
    } else {
        parts.join(", ")
    }
}

fn size_delta(closure: Option<&ClosureDiff>) -> String {
    let Some(closure) = closure else {
        return String::new();
    };
    let diff = closure.new_size as i64 - closure.old_size as i64;
    match diff.cmp(&0) {
        std::cmp::Ordering::Equal => "No size change".to_string(),
        std::cmp::Ordering::Greater => format!("+{}", history::format_size(diff as u64)),
        std::cmp::Ordering::Less => format!("-{}", history::format_size(diff.unsigned_abs())),
    }
}

pub fn summary_head(summary: &Summary) -> SummaryHead {
    SummaryHead {
        counts: package_counts(summary.closure.as_ref()),
        size: size_delta(summary.closure.as_ref()),
        total: history::size_line(summary),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SummaryRow {
    Header(&'static str),
    Package {
        name: String,
        value: String,
        change: ChangeKind,
        full: String,
    },
    Commit {
        id: String,
        subject: String,
    },
    Unit(String),
    Cleanup(String),
}

fn package_value(change: &PackageChange) -> String {
    match change.kind {
        ChangeKind::Added => format!("added {}", change.new.join(", ")),
        ChangeKind::Removed => format!("removed {}", change.old.join(", ")),
        ChangeKind::Changed => format!("{} -> {}", change.old.join(", "), change.new.join(", ")),
    }
}

fn short_commit_id(commit: &Commit) -> String {
    commit.id[..commit.id.len().min(7)].to_string()
}

pub fn summary_rows(summary: &Summary) -> Vec<SummaryRow> {
    let mut rows = Vec::new();
    if let Some(closure) = &summary.closure
        && !closure.packages.is_empty()
    {
        rows.push(SummaryRow::Header("Packages"));
        for change in &closure.packages {
            rows.push(SummaryRow::Package {
                name: change.name.clone(),
                value: package_value(change),
                change: change.kind,
                full: history::package_line(change),
            });
        }
    }
    if !summary.commits.is_empty() {
        rows.push(SummaryRow::Header("Commits"));
        for commit in &summary.commits {
            rows.push(SummaryRow::Commit {
                id: short_commit_id(commit),
                subject: commit.subject.clone(),
            });
        }
    }
    if !summary.failed_units.is_empty() {
        rows.push(SummaryRow::Header("Failed services"));
        for unit in &summary.failed_units {
            rows.push(SummaryRow::Unit(unit.clone()));
        }
    }
    if let Some(cleanup) = &summary.cleanup {
        rows.push(SummaryRow::Cleanup(last_cleanup_text(cleanup)));
    }
    rows
}

/// In `ready` the summary is always shown while one exists; in `done` it
/// only opens through the "Show summary" toggle.
pub fn summary_visible(status: &Status, show_summary_toggle: bool) -> bool {
    status.summary.is_some()
        && (status.phase == Phase::Ready || (status.phase == Phase::Done && show_summary_toggle))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CleanupSelection {
    pub checked: bool,
    pub keep: Option<u32>,
}

impl CleanupSelection {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Reset when the popup leaves `available`, and drop a keep value the daemon no
    /// longer offers.
    pub fn sync(&mut self, phase: Phase, cleanup: Option<&Cleanup>) {
        if phase != Phase::Available {
            self.reset();
            return;
        }
        if self.checked {
            let still_offered = self.keep.zip(cleanup).is_some_and(|(keep, cleanup)| {
                cleanup.choices.iter().any(|choice| choice.keep == keep)
            });
            if !still_offered {
                self.reset();
            }
        }
    }

    pub fn check(&mut self, cleanup: &Cleanup) {
        self.checked = true;
        self.keep = Some(cleanup.keep);
    }

    pub fn uncheck(&mut self) {
        self.reset();
    }

    pub fn set_keep(&mut self, keep: u32) {
        if self.checked {
            self.keep = Some(keep);
        }
    }

    pub fn update_action(&self) -> Action {
        match (self.checked, self.keep) {
            (true, Some(keep)) => Action::UpdateClean(keep),
            _ => Action::Update,
        }
    }
}

/// Moves `current` one offered keep value forward or backward.
pub fn step_keep(choices: &[CleanupChoice], current: u32, delta: i32) -> u32 {
    let mut keeps: Vec<u32> = choices.iter().map(|choice| choice.keep).collect();
    keeps.sort_unstable();
    keeps.dedup();
    if keeps.is_empty() {
        return current;
    }
    let index = keeps.iter().position(|&keep| keep == current).unwrap_or(0) as i32;
    let next = (index + delta).clamp(0, keeps.len() as i32 - 1);
    keeps[next as usize]
}

#[derive(Debug, Clone, PartialEq)]
struct GroupsShape {
    primary: Option<(ButtonAction, ButtonStyle, String)>,
    main: Vec<(ButtonAction, ButtonStyle, String)>,
    later: Vec<(ButtonAction, ButtonStyle, String)>,
    local: Vec<(ButtonAction, ButtonStyle, String)>,
    footer: Vec<(ButtonAction, ButtonStyle, String)>,
}

fn group_shape(items: &[DisplayAction]) -> Vec<(ButtonAction, ButtonStyle, String)> {
    items
        .iter()
        .map(|item| (item.action.clone(), item.style, item.tooltip.clone()))
        .collect()
}

fn groups_shape(groups: &ActionGroups) -> GroupsShape {
    GroupsShape {
        primary: groups
            .primary
            .as_ref()
            .map(|item| (item.action.clone(), item.style, item.tooltip.clone())),
        main: group_shape(&groups.main),
        later: group_shape(&groups.later),
        local: group_shape(&groups.local),
        footer: group_shape(&groups.footer),
    }
}

#[derive(Debug, Clone, PartialEq)]
struct CleanupOffer {
    checked: bool,
    keeps: Vec<u32>,
}

/// What the widget tree looks like for a status: the page, the button
/// groups, the setup choices and the clean-up offer. Equal structures mean
/// the existing widgets can be updated in place (labels, the progress
/// fraction, the badge tone) instead of being torn down and rebuilt, which
/// is what keeps an in-flight click (such as Cancel) and typed or selected
/// input alive across a status update. A tone change alone is not part of
/// this; whether there are warnings, and which summary is shown, are.
#[derive(Debug, Clone, PartialEq)]
pub struct Structure {
    page: Phase,
    has_warnings: bool,
    has_details: bool,
    has_progress: bool,
    show_summary: bool,
    groups: GroupsShape,
    setup_choices: Option<Vec<(String, String)>>,
    has_setup_input: bool,
    cleanup: Option<CleanupOffer>,
}

pub fn structure(status: &Status, show_summary: bool, cleanup: &CleanupSelection) -> Structure {
    let (warnings, rest) = split_details(&status.view.details);
    let groups = group_actions(&status.view.buttons, status.phase, status.summary.is_some());
    Structure {
        page: status.phase,
        has_warnings: !warnings.is_empty(),
        has_details: !rest.is_empty(),
        has_progress: status.view.progress.is_some(),
        show_summary: summary_visible(status, show_summary),
        groups: groups_shape(&groups),
        setup_choices: status.setup.as_ref().map(|setup| {
            setup
                .choices
                .iter()
                .map(|choice| (choice.path.clone(), choice.configuration.clone()))
                .collect()
        }),
        has_setup_input: status
            .setup
            .as_ref()
            .is_some_and(|setup| setup.input.is_some()),
        cleanup: status.cleanup.as_ref().map(|offer| CleanupOffer {
            checked: cleanup.checked,
            keeps: offer.choices.iter().map(|choice| choice.keep).collect(),
        }),
    }
}

/// The text of the currently selected clean-up choice, or the default keep
/// when nothing is selected yet. Shared by the initial render and by the
/// in-place update after a +/- click.
pub fn cleanup_choice_text(cleanup: &Cleanup, selection: &CleanupSelection) -> String {
    let current = selection.keep.unwrap_or(cleanup.keep);
    cleanup
        .choices
        .iter()
        .find(|choice| choice.keep == current)
        .map(|choice| choice.text.clone())
        .unwrap_or_default()
}

pub struct SetupView<'a> {
    pub choices: &'a [SetupChoice],
    pub show_input: bool,
    pub busy: bool,
}

pub fn setup_view(setup: &Setup) -> SetupView<'_> {
    SetupView {
        choices: &setup.choices,
        show_input: setup.input.is_some(),
        busy: setup.busy,
    }
}

pub fn controls_enabled(busy: bool) -> bool {
    !busy
}

/// None when text is empty; otherwise text, or "text\nreason".
pub fn tooltip_text(text: &str, unavailable: Option<&str>) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    Some(match unavailable {
        Some(reason) => format!("{text}\n{reason}"),
        None => text.to_string(),
    })
}

pub fn normalize_path(input: &str) -> String {
    input.trim().to_string()
}

fn plural_generations(count: u32) -> &'static str {
    if count == 1 {
        "generation"
    } else {
        "generations"
    }
}

pub fn last_cleanup_text(result: &CleanupResult) -> String {
    let word = plural_generations(result.removed);
    match &result.freed {
        Some(freed) => format!("Removed {} {word}, freed {freed}.", result.removed),
        None => format!("Removed {} {word}.", result.removed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flake_updater_contracts::history::HistoryKind;
    use flake_updater_contracts::status::{Popup, Progress, SetupInput, View};

    fn cleanup_with(keep: u32, choices: &[(u32, u32)]) -> Cleanup {
        Cleanup {
            total: 14,
            keep,
            label: "Clean up first".to_string(),
            note: "Also deletes unused packages from the Nix store. This cannot be undone."
                .to_string(),
            tooltip: String::new(),
            choices: choices
                .iter()
                .map(|&(keep, remove)| CleanupChoice {
                    keep,
                    remove,
                    text: format!("Keep {keep}, remove {remove} of 14 generations"),
                })
                .collect(),
        }
    }

    #[test]
    fn cleanup_resets_when_phase_leaves_available() {
        let mut selection = CleanupSelection {
            checked: true,
            keep: Some(5),
        };
        selection.sync(Phase::Building, None);
        assert_eq!(selection, CleanupSelection::default());
    }

    #[test]
    fn cleanup_stays_checked_while_keep_is_still_offered() {
        let cleanup = cleanup_with(5, &[(5, 9), (3, 11)]);
        let mut selection = CleanupSelection {
            checked: true,
            keep: Some(5),
        };
        selection.sync(Phase::Available, Some(&cleanup));
        assert!(selection.checked);
        assert_eq!(selection.keep, Some(5));
    }

    #[test]
    fn cleanup_unchecks_when_keep_disappears() {
        let cleanup = cleanup_with(5, &[(3, 11)]);
        let mut selection = CleanupSelection {
            checked: true,
            keep: Some(5),
        };
        selection.sync(Phase::Available, Some(&cleanup));
        assert_eq!(selection, CleanupSelection::default());
    }

    #[test]
    fn checking_starts_at_the_configured_keep() {
        let cleanup = cleanup_with(5, &[(5, 9), (3, 11)]);
        let mut selection = CleanupSelection::default();
        selection.check(&cleanup);
        assert_eq!(selection.update_action(), Action::UpdateClean(5));
    }

    #[test]
    fn unchecked_update_sends_plain_update() {
        let selection = CleanupSelection::default();
        assert_eq!(selection.update_action(), Action::Update);
    }

    #[test]
    fn step_keep_moves_between_offered_values_and_clamps() {
        let choices = [
            CleanupChoice {
                keep: 3,
                remove: 11,
                text: String::new(),
            },
            CleanupChoice {
                keep: 5,
                remove: 9,
                text: String::new(),
            },
        ];
        assert_eq!(step_keep(&choices, 3, 1), 5);
        assert_eq!(step_keep(&choices, 5, 1), 5);
        assert_eq!(step_keep(&choices, 5, -1), 3);
        assert_eq!(step_keep(&choices, 3, -1), 3);
    }

    fn button(action: Action, label: &str) -> Button {
        Button {
            action,
            label: label.to_string(),
            style: ButtonStyle::Normal,
            tooltip: String::new(),
        }
    }

    fn primary_button(action: Action, label: &str) -> Button {
        Button {
            action,
            label: label.to_string(),
            style: ButtonStyle::Primary,
            tooltip: String::new(),
        }
    }

    #[test]
    fn setup_view_reports_input_and_busy() {
        let setup = Setup {
            choices: vec![SetupChoice {
                path: "/home/user/dotfiles".to_string(),
                configuration: "laptop".to_string(),
                label: "dotfiles".to_string(),
                tooltip: String::new(),
            }],
            input: None,
            busy: true,
        };
        let view = setup_view(&setup);
        assert_eq!(view.choices.len(), 1);
        assert!(!view.show_input);
        assert!(view.busy);
    }

    #[test]
    fn controls_are_disabled_while_busy() {
        assert!(controls_enabled(false));
        assert!(!controls_enabled(true));
    }

    #[test]
    fn tooltip_text_is_none_for_empty_text() {
        assert_eq!(tooltip_text("", None), None);
        assert_eq!(tooltip_text("", Some("Unavailable now.")), None);
    }

    #[test]
    fn tooltip_text_returns_the_text_alone_without_a_reason() {
        assert_eq!(
            tooltip_text("Does the thing.", None),
            Some("Does the thing.".to_string())
        );
    }

    #[test]
    fn tooltip_text_appends_the_reason_on_a_second_line() {
        assert_eq!(
            tooltip_text("Does the thing.", Some("Unavailable now.")),
            Some("Does the thing.\nUnavailable now.".to_string())
        );
    }

    #[test]
    fn normalize_path_trims_whitespace() {
        assert_eq!(normalize_path("  ~/dotfiles  "), "~/dotfiles");
    }

    #[test]
    fn last_cleanup_text_covers_singular_and_unknown_freed() {
        assert_eq!(
            last_cleanup_text(&CleanupResult {
                removed: 9,
                freed: Some("12.3 GiB".to_string())
            }),
            "Removed 9 generations, freed 12.3 GiB."
        );
        assert_eq!(
            last_cleanup_text(&CleanupResult {
                removed: 1,
                freed: None
            }),
            "Removed 1 generation."
        );
    }

    fn base_status(phase: Phase) -> Status {
        Status {
            schema: 1,
            version: "0.1.0".to_string(),
            phase,
            popup: Popup::Show,
            view: View {
                title: "Title".to_string(),
                message: "Message".to_string(),
                details: Vec::new(),
                progress: None,
                buttons: Vec::new(),
            },
            relation: Relation::Unchecked,
            running: None,
            remote_revision: None,
            commits: Vec::new(),
            commits_total: 0,
            blocker: None,
            failure: None,
            summary: None,
            restart_required: false,
            checking: false,
            awaiting_password: false,
            password_agent: false,
            focus: false,
            last_check: None,
            last_check_error: None,
            next_check: None,
            snoozed_until: None,
            setup: None,
            cleanup: None,
            generations_total: None,
            roll_back_choices: Vec::new(),
            last_cleanup: None,
        }
    }

    fn no_selection() -> CleanupSelection {
        CleanupSelection::default()
    }

    // --- badge(), one test per condition ---

    #[test]
    fn badge_setup_without_choices_and_a_check_button_is_a_warning() {
        let mut status = base_status(Phase::Setup);
        status.view.buttons = vec![button(Action::Check, "Check")];
        let found = badge(&status);
        assert_eq!(found.tone, Tone::Warning);
        assert_eq!(found.icon, "dialog-warning-symbolic");
    }

    #[test]
    fn badge_setup_without_choices_or_busy_is_busy() {
        let without_choices = base_status(Phase::Setup);
        assert_eq!(badge(&without_choices).tone, Tone::Busy);

        let mut busy = base_status(Phase::Setup);
        busy.setup = Some(Setup {
            choices: Vec::new(),
            input: None,
            busy: true,
        });
        assert_eq!(badge(&busy).tone, Tone::Busy);
    }

    #[test]
    fn badge_other_setup_is_accent_folder() {
        let mut status = base_status(Phase::Setup);
        status.setup = Some(Setup {
            choices: vec![SetupChoice {
                path: "/home/user".to_string(),
                configuration: "laptop".to_string(),
                label: "home".to_string(),
                tooltip: String::new(),
            }],
            input: None,
            busy: false,
        });
        let found = badge(&status);
        assert_eq!(found.tone, Tone::Accent);
        assert_eq!(found.icon, "folder-symbolic");
    }

    #[test]
    fn badge_busy_operation_phases_are_busy() {
        for phase in [
            Phase::Cleaning,
            Phase::Preparing,
            Phase::Building,
            Phase::Activating,
            Phase::RollingBack,
        ] {
            assert_eq!(badge(&base_status(phase)).tone, Tone::Busy, "{phase:?}");
        }
    }

    #[test]
    fn badge_checking_in_idle_available_or_blocked_is_busy() {
        for phase in [Phase::Idle, Phase::Available, Phase::Blocked] {
            let mut status = base_status(phase);
            status.checking = true;
            assert_eq!(badge(&status).tone, Tone::Busy, "{phase:?}");
        }
    }

    #[test]
    fn badge_ready_is_accent_download() {
        let found = badge(&base_status(Phase::Ready));
        assert_eq!(found.tone, Tone::Accent);
        assert_eq!(found.icon, "folder-download-symbolic");
    }

    #[test]
    fn badge_available_is_accent_download() {
        let found = badge(&base_status(Phase::Available));
        assert_eq!(found.tone, Tone::Accent);
        assert_eq!(found.icon, "folder-download-symbolic");
    }

    #[test]
    fn badge_blocked_is_warning() {
        let found = badge(&base_status(Phase::Blocked));
        assert_eq!(found.tone, Tone::Warning);
        assert_eq!(found.icon, "dialog-warning-symbolic");
    }

    #[test]
    fn badge_failed_asking_for_a_password_is_accent_lock() {
        let mut status = base_status(Phase::Failed);
        status.view.title = "Password needed".to_string();
        let found = badge(&status);
        assert_eq!(found.tone, Tone::Accent);
        assert_eq!(found.icon, "dialog-password-symbolic");
    }

    #[test]
    fn badge_other_failed_is_error() {
        let found = badge(&base_status(Phase::Failed));
        assert_eq!(found.tone, Tone::Error);
        assert_eq!(found.icon, "dialog-error-symbolic");
    }

    #[test]
    fn badge_done_with_a_restart_button_is_warning() {
        let mut status = base_status(Phase::Done);
        status.view.buttons = vec![button(Action::Restart, "Restart now")];
        let found = badge(&status);
        assert_eq!(found.tone, Tone::Warning);
        assert_eq!(found.icon, "view-refresh-symbolic");
    }

    #[test]
    fn badge_done_with_failed_services_is_warning_unless_restored() {
        let mut failed = base_status(Phase::Done);
        failed.summary = Some(summary_with_failed_units());
        assert_eq!(badge(&failed).tone, Tone::Warning);

        let mut restored = base_status(Phase::Done);
        restored.summary = Some(summary_with_failed_units());
        restored.view.title = "Previous system restored".to_string();
        assert_eq!(badge(&restored).tone, Tone::Success);
    }

    #[test]
    fn badge_other_done_is_success() {
        let found = badge(&base_status(Phase::Done));
        assert_eq!(found.tone, Tone::Success);
        assert_eq!(found.icon, "object-select-symbolic");
    }

    #[test]
    fn badge_idle_with_a_check_error_is_warning() {
        let mut status = base_status(Phase::Idle);
        status.last_check_error = Some("network error".to_string());
        assert_eq!(badge(&status).tone, Tone::Warning);
    }

    #[test]
    fn badge_idle_up_to_date_is_success() {
        let mut status = base_status(Phase::Idle);
        status.relation = Relation::UpToDate;
        let found = badge(&status);
        assert_eq!(found.tone, Tone::Success);
        assert_eq!(found.icon, "object-select-symbolic");
    }

    #[test]
    fn badge_idle_behind_or_unknown_is_accent_download() {
        for relation in [
            Relation::Behind,
            Relation::UnknownRevision,
            Relation::UnknownCommit,
        ] {
            let mut status = base_status(Phase::Idle);
            status.relation = relation;
            let found = badge(&status);
            assert_eq!(found.tone, Tone::Accent, "{relation:?}");
            assert_eq!(found.icon, "folder-download-symbolic", "{relation:?}");
        }
    }

    #[test]
    fn badge_idle_diverged_or_unchecked_is_accent_download() {
        for relation in [Relation::Diverged, Relation::Unchecked] {
            let mut status = base_status(Phase::Idle);
            status.relation = relation;
            let found = badge(&status);
            assert_eq!(found.tone, Tone::Accent, "{relation:?}");
            assert_eq!(found.icon, "folder-download-symbolic", "{relation:?}");
        }
    }

    fn summary_with_failed_units() -> Summary {
        Summary {
            old_revision: None,
            new_revision: "b".repeat(40),
            commits: Vec::new(),
            commits_total: 0,
            closure: None,
            downloaded_bytes: 0,
            failed_units: vec!["sshd.service".to_string()],
            cleanup: None,
        }
    }

    fn history_entry(result: HistoryResult, failed_units: Vec<String>) -> HistoryEntry {
        HistoryEntry {
            id: "1".to_string(),
            time: 0,
            kind: HistoryKind::Update,
            result,
            summary: Summary {
                old_revision: Some("a".repeat(40)),
                new_revision: "b".repeat(40),
                commits: Vec::new(),
                commits_total: 0,
                closure: None,
                downloaded_bytes: 0,
                failed_units,
                cleanup: None,
            },
            error: None,
        }
    }

    #[test]
    fn history_badge_failed_is_error() {
        let found = history_badge(&history_entry(HistoryResult::Failed, Vec::new()));
        assert_eq!(found.tone, Tone::Error);
        assert_eq!(found.icon, "dialog-error-symbolic");
    }

    #[test]
    fn history_badge_with_failed_units_is_warning() {
        let found = history_badge(&history_entry(
            HistoryResult::Installed,
            vec!["sshd.service".to_string()],
        ));
        assert_eq!(found.tone, Tone::Warning);
        assert_eq!(found.icon, "dialog-warning-symbolic");
    }

    #[test]
    fn history_badge_next_boot_is_accent_restart() {
        let found = history_badge(&history_entry(HistoryResult::NextBoot, Vec::new()));
        assert_eq!(found.tone, Tone::Accent);
        assert_eq!(found.icon, "view-refresh-symbolic");
    }

    #[test]
    fn history_badge_other_is_success() {
        let found = history_badge(&history_entry(HistoryResult::Installed, Vec::new()));
        assert_eq!(found.tone, Tone::Success);
        assert_eq!(found.icon, "object-select-symbolic");
    }

    #[test]
    fn newest_first_reverses_the_storage_order() {
        let first = history_entry(HistoryResult::Installed, Vec::new());
        let mut second = history_entry(HistoryResult::Failed, Vec::new());
        second.id = "2".to_string();
        let mut third = history_entry(HistoryResult::NextBoot, Vec::new());
        third.id = "3".to_string();
        let entries = vec![first.clone(), second.clone(), third.clone()];
        assert_eq!(newest_first(entries), vec![third, second, first]);
    }

    #[test]
    fn main_labels_fit_two_columns_allows_the_longest_button_used_two_up() {
        assert!(main_labels_fit_two_columns(&[
            "Install at next boot",
            "Later"
        ]));
    }

    #[test]
    fn main_labels_fit_two_columns_rejects_a_longer_label() {
        assert!(!main_labels_fit_two_columns(&[
            "Install at next boot, right now"
        ]));
    }

    // --- group_actions(), one test per group ---

    #[test]
    fn group_actions_pulls_out_the_first_primary_button() {
        let buttons = vec![
            primary_button(Action::Update, "Install now"),
            button(Action::Cancel, "Cancel"),
        ];
        let groups = group_actions(&buttons, Phase::Ready, false);
        assert_eq!(
            groups.primary.map(|action| action.action),
            Some(ButtonAction::Daemon(Action::Update))
        );
        assert_eq!(groups.main.len(), 1);
    }

    #[test]
    fn group_actions_appends_show_summary_to_main_only_when_done() {
        let buttons = vec![button(Action::Close, "Close")];
        let without = group_actions(&buttons, Phase::Done, false);
        assert_eq!(without.main.len(), 1);
        let with = group_actions(&buttons, Phase::Done, true);
        assert_eq!(with.main.len(), 2);
        assert_eq!(with.main[1].action, ButtonAction::ShowSummary);
        assert_eq!(
            with.main[1].tooltip,
            "Shows or hides the details of this change."
        );

        let ready = group_actions(&buttons, Phase::Ready, true);
        assert_eq!(ready.main.len(), 1);
    }

    #[test]
    fn group_actions_collects_later_buttons_into_their_own_group() {
        let buttons = vec![
            button(Action::Update, "Update now"),
            button(Action::Later1h, "1 hour"),
            button(Action::Later4h, "4 hours"),
            button(Action::LaterTomorrow, "Tomorrow"),
        ];
        let groups = group_actions(&buttons, Phase::Available, false);
        assert_eq!(groups.main.len(), 1);
        assert_eq!(groups.later.len(), 3);
    }

    #[test]
    fn group_actions_collects_test_and_switch_into_local_unless_primary() {
        let buttons = vec![
            button(Action::Retry, "Check again"),
            button(Action::Test, "Test changes"),
            primary_button(Action::Switch, "Switch to changes"),
        ];
        let groups = group_actions(&buttons, Phase::Done, false);
        assert_eq!(
            groups.primary.map(|action| action.action),
            Some(ButtonAction::Daemon(Action::Switch))
        );
        assert_eq!(groups.local.len(), 1);
        assert_eq!(groups.main.len(), 1);
    }

    #[test]
    fn group_actions_sends_setup_and_outside_roll_back_to_the_footer() {
        let buttons = vec![
            button(Action::Setup, "Choose another folder"),
            button(Action::RollBack, "Roll back"),
            button(Action::Hide, "Not now"),
        ];
        let groups = group_actions(&buttons, Phase::Available, false);
        assert_eq!(groups.footer.len(), 2);
        assert_eq!(groups.main.len(), 1);
    }

    #[test]
    fn group_actions_keeps_roll_back_in_main_for_failed_and_done() {
        let buttons = vec![button(Action::RollBack, "Roll back")];
        for phase in [Phase::Failed, Phase::Done] {
            let groups = group_actions(&buttons, phase, false);
            assert!(groups.footer.is_empty(), "{phase:?}");
            assert_eq!(groups.main.len(), 1, "{phase:?}");
        }
    }

    #[test]
    fn split_details_separates_warnings_from_the_rest() {
        let details = vec![
            "On battery, 34%.".to_string(),
            "Warning: something else.".to_string(),
            "Metered connection.".to_string(),
            "A restart is needed to finish this update.".to_string(),
        ];
        let (warnings, rest) = split_details(&details);
        assert_eq!(warnings.len(), 3);
        assert_eq!(
            rest,
            vec!["A restart is needed to finish this update.".to_string()]
        );
    }

    fn closure_with(changes: Vec<PackageChange>, old_size: u64, new_size: u64) -> ClosureDiff {
        ClosureDiff {
            packages: changes,
            old_size,
            new_size,
        }
    }

    fn package(name: &str, kind: ChangeKind) -> PackageChange {
        PackageChange {
            name: name.to_string(),
            kind,
            old: vec!["1".to_string()],
            new: vec!["2".to_string()],
        }
    }

    fn summary_with_closure(closure: Option<ClosureDiff>) -> Summary {
        Summary {
            old_revision: Some("a".repeat(40)),
            new_revision: "b".repeat(40),
            commits: Vec::new(),
            commits_total: 0,
            closure,
            downloaded_bytes: 0,
            failed_units: Vec::new(),
            cleanup: None,
        }
    }

    #[test]
    fn summary_head_counts_leave_out_zero_parts() {
        let closure = closure_with(
            vec![
                package("a", ChangeKind::Added),
                package("b", ChangeKind::Added),
                package("c", ChangeKind::Added),
            ],
            0,
            0,
        );
        let head = summary_head(&summary_with_closure(Some(closure)));
        assert_eq!(head.counts, "3 added");
    }

    #[test]
    fn summary_head_counts_join_changed_added_removed_in_order() {
        let mut changes = Vec::new();
        for _ in 0..12 {
            changes.push(package("x", ChangeKind::Changed));
        }
        for _ in 0..3 {
            changes.push(package("y", ChangeKind::Added));
        }
        changes.push(package("z", ChangeKind::Removed));
        let closure = closure_with(changes, 0, 0);
        let head = summary_head(&summary_with_closure(Some(closure)));
        assert_eq!(head.counts, "12 changed, 3 added, 1 removed");
    }

    #[test]
    fn summary_head_without_a_closure_has_no_package_changes_and_no_size_change() {
        let head = summary_head(&summary_with_closure(None));
        assert_eq!(head.counts, "");
        assert_eq!(head.size, "");
        assert_eq!(head.total, "Package sizes are unknown.");
    }

    #[test]
    fn summary_head_reports_no_size_change_when_sizes_are_equal() {
        let closure = closure_with(Vec::new(), 2048, 2048);
        let head = summary_head(&summary_with_closure(Some(closure)));
        assert_eq!(head.size, "No size change");
    }

    #[test]
    fn summary_head_formats_a_growing_and_a_shrinking_size() {
        let growing = closure_with(Vec::new(), 0, 35_651_584);
        let head = summary_head(&summary_with_closure(Some(growing)));
        assert_eq!(head.size, "+34.0 MiB");

        let shrinking = closure_with(Vec::new(), 1_288_490_189, 0);
        let head = summary_head(&summary_with_closure(Some(shrinking)));
        assert_eq!(head.size, "-1.2 GiB");
    }

    #[test]
    fn summary_rows_lists_headings_packages_commits_units_and_cleanup() {
        let summary = Summary {
            old_revision: Some("a".repeat(40)),
            new_revision: "b".repeat(40),
            commits: vec![Commit {
                id: "1234567890".to_string(),
                subject: "Bump nixpkgs".to_string(),
                author: "merrinx".to_string(),
                time: 0,
            }],
            commits_total: 1,
            closure: Some(closure_with(
                vec![PackageChange {
                    name: "hello".to_string(),
                    kind: ChangeKind::Changed,
                    old: vec!["2.12".to_string()],
                    new: vec!["2.13".to_string()],
                }],
                1024,
                2048,
            )),
            downloaded_bytes: 0,
            failed_units: vec!["sshd.service".to_string()],
            cleanup: Some(CleanupResult {
                removed: 9,
                freed: Some("12.3 GiB".to_string()),
            }),
        };
        let rows = summary_rows(&summary);
        assert_eq!(
            rows,
            vec![
                SummaryRow::Header("Packages"),
                SummaryRow::Package {
                    name: "hello".to_string(),
                    value: "2.12 -> 2.13".to_string(),
                    change: ChangeKind::Changed,
                    full: "hello 2.12 -> 2.13".to_string(),
                },
                SummaryRow::Header("Commits"),
                SummaryRow::Commit {
                    id: "1234567".to_string(),
                    subject: "Bump nixpkgs".to_string(),
                },
                SummaryRow::Header("Failed services"),
                SummaryRow::Unit("sshd.service".to_string()),
                SummaryRow::Cleanup("Removed 9 generations, freed 12.3 GiB.".to_string()),
            ]
        );
    }

    #[test]
    fn structure_is_unchanged_when_only_progress_or_message_text_changes() {
        let mut building = base_status(Phase::Building);
        building.view.buttons = vec![button(Action::Cancel, "Cancel")];
        building.view.progress = Some(Progress {
            percent: 10,
            text: "Downloading".to_string(),
        });
        let before = structure(&building, false, &no_selection());

        building.view.message = "Still updating".to_string();
        building.view.progress = Some(Progress {
            percent: 90,
            text: "Almost done".to_string(),
        });
        let after = structure(&building, false, &no_selection());

        assert_eq!(before, after);
    }

    #[test]
    fn structure_changes_with_the_page() {
        let idle = structure(&base_status(Phase::Idle), false, &no_selection());
        let available = structure(&base_status(Phase::Available), false, &no_selection());
        assert_ne!(idle, available);
    }

    #[test]
    fn structure_changes_when_the_button_set_differs() {
        let mut a = base_status(Phase::Blocked);
        a.view.buttons = vec![button(Action::Retry, "Check again")];
        let mut b = base_status(Phase::Blocked);
        b.view.buttons = vec![
            button(Action::Setup, "Choose another folder"),
            button(Action::Hide, "Not now"),
        ];
        assert_ne!(
            structure(&a, false, &no_selection()),
            structure(&b, false, &no_selection())
        );
    }

    #[test]
    fn structure_changes_when_only_a_button_tooltip_differs() {
        let mut a = base_status(Phase::Blocked);
        a.view.buttons = vec![button(Action::Retry, "Check again")];
        let mut b = a.clone();
        b.view.buttons[0].tooltip = "A different tooltip.".to_string();
        assert_ne!(
            structure(&a, false, &no_selection()),
            structure(&b, false, &no_selection())
        );
    }

    #[test]
    fn structure_is_equal_across_a_tone_change() {
        let mut password_needed = base_status(Phase::Failed);
        password_needed.view.title = "Password needed".to_string();
        let mut other_failure = base_status(Phase::Failed);
        other_failure.view.title = "Something else".to_string();
        // Different titles give different tones (accent vs error) but the
        // same page and no buttons, so the structure must still match.
        assert_eq!(
            structure(&password_needed, false, &no_selection()),
            structure(&other_failure, false, &no_selection())
        );
    }

    #[test]
    fn structure_tracks_setup_choices_but_not_typed_input_text() {
        let choice = SetupChoice {
            path: "/home/user/dotfiles".to_string(),
            configuration: "laptop".to_string(),
            label: "dotfiles".to_string(),
            tooltip: String::new(),
        };
        let mut found = base_status(Phase::Setup);
        found.setup = Some(Setup {
            choices: vec![choice.clone()],
            input: Some(SetupInput {
                label: "Folder".to_string(),
                submit: "Use this folder".to_string(),
                browse: "Browse".to_string(),
                submit_tooltip: String::new(),
                browse_tooltip: String::new(),
            }),
            busy: false,
        });
        let before = structure(&found, false, &no_selection());

        // Typing into the entry only changes `SetupInput` text, not the choice list.
        let mut typed = found.clone();
        typed.setup.as_mut().unwrap().input = Some(SetupInput {
            label: "~/typed/path".to_string(),
            submit: "Use this folder".to_string(),
            browse: "Browse".to_string(),
            submit_tooltip: String::new(),
            browse_tooltip: String::new(),
        });
        assert_eq!(before, structure(&typed, false, &no_selection()));

        // A different set of choices (e.g. a fresh search) is a real structure change.
        let mut nothing_found = found.clone();
        nothing_found.setup.as_mut().unwrap().choices = Vec::new();
        assert_ne!(before, structure(&nothing_found, false, &no_selection()));
    }

    #[test]
    fn structure_is_unchanged_when_only_setup_busy_changes() {
        // A search finishing (busy true -> false) with the same choices and
        // input already present must not force a rebuild: the window only
        // keeps the setup controls' typed text and keyboard focus alive by
        // never rebuilding, so their enabled state has to be updated in
        // place from `setup.busy` on every render instead.
        let input = Some(SetupInput {
            label: "Folder".to_string(),
            submit: "Use this folder".to_string(),
            browse: "Browse".to_string(),
            submit_tooltip: String::new(),
            browse_tooltip: String::new(),
        });
        let mut searching = base_status(Phase::Setup);
        searching.setup = Some(Setup {
            choices: Vec::new(),
            input: input.clone(),
            busy: true,
        });
        let mut finished = base_status(Phase::Setup);
        finished.setup = Some(Setup {
            choices: Vec::new(),
            input,
            busy: false,
        });
        assert_eq!(
            structure(&searching, false, &no_selection()),
            structure(&finished, false, &no_selection())
        );
    }

    #[test]
    fn structure_tracks_the_cleanup_offer_and_checked_state_but_not_its_text() {
        let cleanup = cleanup_with(5, &[(5, 9), (3, 11)]);
        let mut available = base_status(Phase::Available);
        available.cleanup = Some(cleanup.clone());
        let unchecked = structure(&available, false, &no_selection());

        // Daemon text (label/note/total) changing without the choice set changing
        // is not a structure change.
        let mut retexted = available.clone();
        retexted.cleanup.as_mut().unwrap().note = "A different note.".to_string();
        assert_eq!(unchecked, structure(&retexted, false, &no_selection()));

        // Checking the box shows the note and selector: a real structure change.
        let mut checked_selection = CleanupSelection::default();
        checked_selection.check(&cleanup);
        let checked = structure(&available, false, &checked_selection);
        assert_ne!(unchecked, checked);

        // No offer at all removes the whole block.
        let mut none_offered = available;
        none_offered.cleanup = None;
        assert_ne!(unchecked, structure(&none_offered, false, &no_selection()));
    }

    #[test]
    fn structure_tracks_warnings_and_which_summary_is_shown() {
        let mut with_warning = base_status(Phase::Available);
        with_warning.view.details = vec!["On battery.".to_string()];
        let mut without_warning = base_status(Phase::Available);
        without_warning.view.details = vec!["A restart is needed.".to_string()];
        assert_ne!(
            structure(&with_warning, false, &no_selection()),
            structure(&without_warning, false, &no_selection())
        );

        let mut done = base_status(Phase::Done);
        done.summary = Some(summary_with_closure(None));
        let closed = structure(&done, false, &no_selection());
        let opened = structure(&done, true, &no_selection());
        assert_ne!(closed, opened);
    }

    #[test]
    fn cleanup_choice_text_returns_the_selected_or_default_keep() {
        let cleanup = cleanup_with(5, &[(5, 9), (3, 11)]);
        assert_eq!(
            cleanup_choice_text(&cleanup, &no_selection()),
            "Keep 5, remove 9 of 14 generations"
        );
        let mut selection = CleanupSelection::default();
        selection.check(&cleanup);
        selection.set_keep(3);
        assert_eq!(
            cleanup_choice_text(&cleanup, &selection),
            "Keep 3, remove 11 of 14 generations"
        );
    }
}
