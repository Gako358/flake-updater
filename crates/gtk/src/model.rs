//! Pure UI logic, kept free of GTK types so it can be unit tested without a display.

use flake_updater_contracts::status::{
    Action, Button, ButtonStyle, ChangeKind, Cleanup, CleanupChoice, CleanupResult, Commit,
    PackageChange, Phase, Setup, SetupChoice, Status, Summary,
};

fn is_local(action: &ButtonAction) -> bool {
    matches!(action, ButtonAction::Daemon(Action::Test | Action::Switch))
}

/// Splits `Test changes`/`Switch to changes` into their own row, so the window
/// can show them separately from the other buttons. In `Done` they stay with
/// the rest, since the local buttons there belong to the finished operation
/// (e.g. `Switch to changes` after a passed test) rather than a second row.
pub fn split_local(
    buttons: Vec<DisplayButton>,
    phase: Phase,
) -> (Vec<DisplayButton>, Vec<DisplayButton>) {
    if phase == Phase::Done {
        return (Vec::new(), buttons);
    }
    let mut local = Vec::new();
    let mut rest = Vec::new();
    for button in buttons {
        match &button {
            DisplayButton::Single(action) if is_local(&action.action) => local.push(button),
            _ => rest.push(button),
        }
    }
    (local, rest)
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
pub enum ButtonAction {
    Daemon(Action),
    ShowSummary,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DisplayAction {
    pub action: ButtonAction,
    pub label: String,
    pub style: ButtonStyle,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DisplayButton {
    Single(DisplayAction),
    Later(Vec<DisplayAction>),
}

/// Groups the `later-*` buttons under one slot and appends a local "Show summary"
/// button when the phase is done and a summary exists.
pub fn build_buttons(buttons: &[Button], phase: Phase, has_summary: bool) -> Vec<DisplayButton> {
    let mut items: Vec<DisplayAction> = buttons
        .iter()
        .map(|button| DisplayAction {
            action: ButtonAction::Daemon(button.action),
            label: button.label.clone(),
            style: button.style,
        })
        .collect();
    if phase == Phase::Done && has_summary {
        items.push(DisplayAction {
            action: ButtonAction::ShowSummary,
            label: "Show summary".to_string(),
            style: ButtonStyle::Normal,
        });
    }
    group_later(&items)
}

fn is_later(action: &ButtonAction) -> bool {
    matches!(
        action,
        ButtonAction::Daemon(Action::Later1h | Action::Later4h | Action::LaterTomorrow)
    )
}

fn group_later(items: &[DisplayAction]) -> Vec<DisplayButton> {
    let mut result: Vec<DisplayButton> = Vec::new();
    let mut later_index: Option<usize> = None;
    for item in items {
        if is_later(&item.action) {
            match later_index {
                Some(index) => {
                    if let DisplayButton::Later(group) = &mut result[index] {
                        group.push(item.clone());
                    }
                }
                None => {
                    later_index = Some(result.len());
                    result.push(DisplayButton::Later(vec![item.clone()]));
                }
            }
        } else {
            result.push(DisplayButton::Single(item.clone()));
        }
    }
    result
}

#[derive(Debug, Clone, PartialEq)]
enum ButtonSlot {
    Single(ButtonAction, ButtonStyle),
    Later(Vec<(ButtonAction, ButtonStyle)>),
}

fn button_slots(buttons: &[DisplayButton]) -> Vec<ButtonSlot> {
    buttons
        .iter()
        .map(|button| match button {
            DisplayButton::Single(action) => {
                ButtonSlot::Single(action.action.clone(), action.style)
            }
            DisplayButton::Later(group) => ButtonSlot::Later(
                group
                    .iter()
                    .map(|action| (action.action.clone(), action.style))
                    .collect(),
            ),
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
struct CleanupOffer {
    checked: bool,
    keeps: Vec<u32>,
}

/// What the widget tree looks like for a status: the page, the button set, the
/// setup choices and the clean-up offer. Equal structures mean the existing
/// widgets can be updated in place (labels, the progress fraction) instead of
/// being torn down and rebuilt, which is what keeps an in-flight click (such as
/// Cancel) and typed or selected input alive across a status update.
#[derive(Debug, Clone, PartialEq)]
pub struct Structure {
    page: Phase,
    has_details: bool,
    has_progress: bool,
    show_summary: bool,
    buttons: Vec<ButtonSlot>,
    setup_choices: Option<Vec<(String, String)>>,
    has_setup_input: bool,
    cleanup: Option<CleanupOffer>,
}

pub fn structure(status: &Status, show_summary: bool, cleanup: &CleanupSelection) -> Structure {
    let display_buttons =
        build_buttons(&status.view.buttons, status.phase, status.summary.is_some());
    Structure {
        page: status.phase,
        has_details: !status.view.details.is_empty(),
        has_progress: status.view.progress.is_some(),
        show_summary: status.phase == Phase::Done && show_summary && status.summary.is_some(),
        buttons: button_slots(&display_buttons),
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

pub fn normalize_path(input: &str) -> String {
    input.trim().to_string()
}

pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub struct SummaryText {
    pub size_line: String,
    pub package_lines: Vec<String>,
    pub commit_lines: Vec<String>,
    pub failed_lines: Vec<String>,
    pub cleanup_line: Option<String>,
}

pub fn summary_text(summary: &Summary) -> SummaryText {
    let size_line = match &summary.closure {
        Some(closure) => format!(
            "{} -> {}",
            format_size(closure.old_size),
            format_size(closure.new_size)
        ),
        None => "Package sizes are unknown.".to_string(),
    };
    let package_lines = summary
        .closure
        .as_ref()
        .map(|closure| closure.packages.iter().map(package_line).collect())
        .unwrap_or_default();
    let commit_lines = summary.commits.iter().map(commit_line).collect();
    SummaryText {
        size_line,
        package_lines,
        commit_lines,
        failed_lines: summary.failed_units.clone(),
        cleanup_line: summary.cleanup.as_ref().map(last_cleanup_text),
    }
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

fn package_line(change: &PackageChange) -> String {
    match change.kind {
        ChangeKind::Added => format!("{} added ({})", change.name, change.new.join(", ")),
        ChangeKind::Removed => format!("{} removed ({})", change.name, change.old.join(", ")),
        ChangeKind::Changed => format!(
            "{} {} -> {}",
            change.name,
            change.old.join(", "),
            change.new.join(", ")
        ),
    }
}

fn commit_line(commit: &Commit) -> String {
    let short = &commit.id[..commit.id.len().min(7)];
    format!("{short} {}", commit.subject)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flake_updater_contracts::status::{
        ClosureDiff, Popup, Progress, Relation, SetupInput, View,
    };

    fn cleanup_with(keep: u32, choices: &[(u32, u32)]) -> Cleanup {
        Cleanup {
            total: 14,
            keep,
            label: "Clean up first".to_string(),
            note: "Also deletes unused packages from the Nix store. This cannot be undone."
                .to_string(),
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
        }
    }

    #[test]
    fn later_buttons_group_into_one_slot_at_their_position() {
        let buttons = vec![
            button(Action::Update, "Update now"),
            button(Action::Later1h, "1 hour"),
            button(Action::Later4h, "4 hours"),
            button(Action::LaterTomorrow, "Tomorrow"),
        ];
        let grouped = build_buttons(&buttons, Phase::Available, false);
        assert_eq!(grouped.len(), 2);
        assert!(matches!(grouped[0], DisplayButton::Single(_)));
        match &grouped[1] {
            DisplayButton::Later(group) => assert_eq!(group.len(), 3),
            DisplayButton::Single(_) => panic!("expected a later group"),
        }
    }

    #[test]
    fn buttons_without_later_actions_stay_single() {
        let buttons = vec![
            button(Action::Retry, "Retry"),
            button(Action::Close, "Close"),
        ];
        let grouped = build_buttons(&buttons, Phase::Failed, false);
        assert_eq!(grouped.len(), 2);
        assert!(
            grouped
                .iter()
                .all(|item| matches!(item, DisplayButton::Single(_)))
        );
    }

    #[test]
    fn local_buttons_get_their_own_row_except_when_done() {
        let buttons = vec![
            button(Action::Retry, "Check again"),
            button(Action::Test, "Test changes"),
            button(Action::Switch, "Switch to changes"),
        ];
        let grouped = build_buttons(&buttons, Phase::Available, false);
        let (local, rest) = split_local(grouped.clone(), Phase::Available);
        assert_eq!(local.len(), 2);
        assert_eq!(rest.len(), 1);

        let (local_done, rest_done) = split_local(grouped, Phase::Done);
        assert!(local_done.is_empty());
        assert_eq!(rest_done.len(), 3);
    }

    #[test]
    fn show_summary_is_appended_only_when_done_with_a_summary() {
        let buttons = vec![button(Action::Close, "Close")];
        let without = build_buttons(&buttons, Phase::Done, false);
        assert_eq!(without.len(), 1);
        let with = build_buttons(&buttons, Phase::Done, true);
        assert_eq!(with.len(), 2);
        match &with[1] {
            DisplayButton::Single(action) => assert_eq!(action.action, ButtonAction::ShowSummary),
            DisplayButton::Later(_) => panic!("Show summary must not be grouped"),
        }
    }

    #[test]
    fn setup_view_reports_input_and_busy() {
        let setup = Setup {
            choices: vec![SetupChoice {
                path: "/home/user/dotfiles".to_string(),
                configuration: "laptop".to_string(),
                label: "dotfiles".to_string(),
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
    fn normalize_path_trims_whitespace() {
        assert_eq!(normalize_path("  ~/dotfiles  "), "~/dotfiles");
    }

    #[test]
    fn format_size_picks_the_right_unit() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1536), "1.5 KiB");
        assert_eq!(
            format_size(12 * 1024 * 1024 * 1024 + 300 * 1024 * 1024),
            "12.3 GiB"
        );
    }

    #[test]
    fn summary_text_lists_packages_sizes_commits_and_failed_services() {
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
            closure: Some(ClosureDiff {
                packages: vec![PackageChange {
                    name: "hello".to_string(),
                    kind: ChangeKind::Changed,
                    old: vec!["2.12".to_string()],
                    new: vec!["2.13".to_string()],
                }],
                old_size: 1024,
                new_size: 2048,
            }),
            downloaded_bytes: 0,
            failed_units: vec!["sshd.service".to_string()],
            cleanup: Some(CleanupResult::default()),
        };
        let text = summary_text(&summary);
        assert_eq!(text.size_line, "1.0 KiB -> 2.0 KiB");
        assert_eq!(text.package_lines, vec!["hello 2.12 -> 2.13".to_string()]);
        assert_eq!(text.commit_lines, vec!["1234567 Bump nixpkgs".to_string()]);
        assert_eq!(text.failed_lines, vec!["sshd.service".to_string()]);
    }

    #[test]
    fn summary_text_without_closure_reports_unknown_sizes() {
        let summary = Summary {
            old_revision: None,
            new_revision: "b".repeat(40),
            commits: Vec::new(),
            commits_total: 0,
            closure: None,
            downloaded_bytes: 0,
            failed_units: Vec::new(),
            cleanup: None,
        };
        let text = summary_text(&summary);
        assert_eq!(text.size_line, "Package sizes are unknown.");
        assert!(text.package_lines.is_empty());
        assert_eq!(text.cleanup_line, None);
    }

    #[test]
    fn summary_text_shows_the_cleanup_result() {
        let summary = Summary {
            old_revision: None,
            new_revision: "b".repeat(40),
            commits: Vec::new(),
            commits_total: 0,
            closure: None,
            downloaded_bytes: 0,
            failed_units: Vec::new(),
            cleanup: Some(CleanupResult {
                removed: 9,
                freed: Some("12.3 GiB".to_string()),
            }),
        };
        let text = summary_text(&summary);
        assert_eq!(
            text.cleanup_line,
            Some("Removed 9 generations, freed 12.3 GiB.".to_string())
        );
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
            last_cleanup: None,
        }
    }

    fn no_selection() -> CleanupSelection {
        CleanupSelection::default()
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
    fn structure_tracks_setup_choices_but_not_typed_input_text() {
        let choice = SetupChoice {
            path: "/home/user/dotfiles".to_string(),
            configuration: "laptop".to_string(),
            label: "dotfiles".to_string(),
        };
        let mut found = base_status(Phase::Setup);
        found.setup = Some(Setup {
            choices: vec![choice.clone()],
            input: Some(SetupInput {
                label: "Folder".to_string(),
                submit: "Use this folder".to_string(),
                browse: "Browse".to_string(),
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
