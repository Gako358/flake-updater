use adw::prelude::*;

use crate::model::{Badge, Tone};

pub struct StatusBadge {
    container: gtk::Box,
    image: gtk::Image,
    spinner: gtk::Spinner,
}

const TONE_CLASSES: [&str; 4] = ["accent", "success", "warning", "error"];

/// Shared with `history.rs`, which draws the same tone icons at a smaller
/// size next to each history row.
pub(crate) fn tone_class(tone: Tone) -> &'static str {
    match tone {
        Tone::Accent | Tone::Busy => "accent",
        Tone::Success => "success",
        Tone::Warning => "warning",
        Tone::Error => "error",
    }
}

impl StatusBadge {
    pub fn new(size: i32) -> StatusBadge {
        let icon_size = size / 2;
        let container = gtk::Box::builder()
            .css_classes(["status-badge"])
            // The one visible child then fills the badge, so it is centred.
            .homogeneous(true)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .width_request(size)
            .height_request(size)
            .build();
        let image = gtk::Image::builder()
            .pixel_size(icon_size)
            .visible(false)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        let spinner = gtk::Spinner::builder()
            .width_request(icon_size)
            .height_request(icon_size)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        container.append(&image);
        container.append(&spinner);
        StatusBadge {
            container,
            image,
            spinner,
        }
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.container.upcast_ref()
    }

    pub fn set(&self, badge: &Badge) {
        for class in TONE_CLASSES {
            self.container.remove_css_class(class);
        }
        match badge.tone {
            Tone::Busy => {
                self.image.set_visible(false);
                self.spinner.set_visible(true);
                self.spinner.set_spinning(true);
            }
            tone => {
                self.spinner.set_spinning(false);
                self.spinner.set_visible(false);
                self.image.set_icon_name(Some(badge.icon));
                self.image.set_visible(true);
                self.container.add_css_class(tone_class(tone));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model;
    use flake_updater_contracts::history::{HistoryEntry, HistoryKind, HistoryResult};
    use flake_updater_contracts::status::{
        Action, Button, ButtonStyle, Phase, Popup, Relation, Setup, Status, Summary, View,
    };

    // These are exactly the icon names `model::badge`/`model::history_badge`
    // return. If one of them changes, it may not exist in an older GTK.
    const ALLOWED_ICONS: [&str; 7] = [
        "dialog-warning-symbolic",
        "folder-symbolic",
        "folder-download-symbolic",
        "dialog-password-symbolic",
        "dialog-error-symbolic",
        "view-refresh-symbolic",
        "object-select-symbolic",
    ];

    fn base_status(phase: Phase) -> Status {
        Status {
            schema: 1,
            version: "0.1.0".to_string(),
            phase,
            popup: Popup::Show,
            view: View {
                title: "Title".to_string(),
                message: String::new(),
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

    fn button(action: Action) -> Button {
        Button {
            action,
            label: String::new(),
            style: ButtonStyle::Normal,
            tooltip: String::new(),
        }
    }

    fn summary_with(failed_units: Vec<String>) -> Summary {
        Summary {
            old_revision: None,
            new_revision: "b".repeat(40),
            commits: Vec::new(),
            commits_total: 0,
            closure: None,
            downloaded_bytes: 0,
            failed_units,
            cleanup: None,
        }
    }

    fn assert_case(status: &Status, expected_tone: Tone, label: &str) {
        let got = model::badge(status);
        assert!(
            matches!(got.tone, Tone::Busy) || ALLOWED_ICONS.contains(&got.icon),
            "{label}: icon {:?} is not in the tone table",
            got.icon
        );
        assert_eq!(got.tone, expected_tone, "{label}: wrong tone");
    }

    #[test]
    fn tone_table_setup_rows() {
        let mut checking_setup = base_status(Phase::Setup);
        checking_setup.view.buttons = vec![button(Action::Check)];
        assert_case(&checking_setup, Tone::Warning, "setup, null, check button");

        let waiting_setup = base_status(Phase::Setup);
        assert_case(&waiting_setup, Tone::Busy, "setup, null, no check button");

        let mut busy_setup = base_status(Phase::Setup);
        busy_setup.setup = Some(Setup {
            choices: Vec::new(),
            input: None,
            busy: true,
        });
        assert_case(&busy_setup, Tone::Busy, "setup, busy");

        let mut other_setup = base_status(Phase::Setup);
        other_setup.setup = Some(Setup {
            choices: Vec::new(),
            input: None,
            busy: false,
        });
        assert_case(&other_setup, Tone::Accent, "other setup");
    }

    #[test]
    fn tone_table_busy_phases() {
        for phase in [
            Phase::Cleaning,
            Phase::Preparing,
            Phase::Building,
            Phase::Activating,
            Phase::RollingBack,
        ] {
            assert_case(&base_status(phase), Tone::Busy, "busy phase");
        }
        for phase in [Phase::Idle, Phase::Available, Phase::Blocked] {
            let mut status = base_status(phase);
            status.checking = true;
            assert_case(&status, Tone::Busy, "checking");
        }
    }

    #[test]
    fn tone_table_ready_and_available() {
        assert_case(&base_status(Phase::Ready), Tone::Accent, "ready");
        assert_case(&base_status(Phase::Available), Tone::Accent, "available");
    }

    #[test]
    fn tone_table_blocked() {
        assert_case(&base_status(Phase::Blocked), Tone::Warning, "blocked");
    }

    #[test]
    fn tone_table_failed_rows() {
        let mut password = base_status(Phase::Failed);
        password.view.title = "Password needed".to_string();
        assert_case(&password, Tone::Accent, "failed, password needed");

        let mut other = base_status(Phase::Failed);
        other.view.title = "Something failed".to_string();
        assert_case(&other, Tone::Error, "failed, other");
    }

    #[test]
    fn tone_table_done_rows() {
        let mut restart = base_status(Phase::Done);
        restart.view.buttons = vec![button(Action::Restart)];
        assert_case(&restart, Tone::Warning, "done, restart button");

        let mut failed_services = base_status(Phase::Done);
        failed_services.summary = Some(summary_with(vec!["sshd.service".to_string()]));
        assert_case(&failed_services, Tone::Warning, "done, failed services");

        let mut restored = base_status(Phase::Done);
        restored.view.title = "Previous system restored".to_string();
        restored.summary = Some(summary_with(vec!["sshd.service".to_string()]));
        assert_case(
            &restored,
            Tone::Success,
            "done, previous system restored title wins",
        );

        let mut other_done = base_status(Phase::Done);
        other_done.summary = Some(summary_with(Vec::new()));
        assert_case(&other_done, Tone::Success, "other done");
    }

    #[test]
    fn tone_table_idle_rows() {
        let mut errored = base_status(Phase::Idle);
        errored.last_check_error = Some("network error".to_string());
        assert_case(&errored, Tone::Warning, "idle, last check error");

        let mut up_to_date = base_status(Phase::Idle);
        up_to_date.relation = Relation::UpToDate;
        assert_case(&up_to_date, Tone::Success, "idle, up to date");

        for relation in [
            Relation::Behind,
            Relation::UnknownRevision,
            Relation::UnknownCommit,
        ] {
            let mut status = base_status(Phase::Idle);
            status.relation = relation;
            assert_case(&status, Tone::Accent, "idle, behind-like");
        }

        for relation in [Relation::Diverged, Relation::Unchecked] {
            let mut status = base_status(Phase::Idle);
            status.relation = relation;
            assert_case(&status, Tone::Accent, "idle, diverged/unchecked");
        }
    }

    fn history_entry(
        kind: HistoryKind,
        result: HistoryResult,
        failed_units: Vec<String>,
    ) -> HistoryEntry {
        HistoryEntry {
            id: "op-1".to_string(),
            time: 0,
            kind,
            result,
            summary: summary_with(failed_units),
            error: None,
        }
    }

    #[test]
    fn history_tone_table() {
        let failed = history_entry(HistoryKind::Update, HistoryResult::Failed, Vec::new());
        let badge = model::history_badge(&failed);
        assert_eq!(badge.tone, Tone::Error);
        assert_eq!(badge.icon, "dialog-error-symbolic");

        let with_failed_service = history_entry(
            HistoryKind::Update,
            HistoryResult::Installed,
            vec!["sshd.service".to_string()],
        );
        let badge = model::history_badge(&with_failed_service);
        assert_eq!(badge.tone, Tone::Warning);
        assert_eq!(badge.icon, "dialog-warning-symbolic");

        let next_boot = history_entry(HistoryKind::Update, HistoryResult::NextBoot, Vec::new());
        let badge = model::history_badge(&next_boot);
        assert_eq!(badge.tone, Tone::Accent);
        assert_eq!(badge.icon, "view-refresh-symbolic");

        let installed = history_entry(HistoryKind::Switch, HistoryResult::Installed, Vec::new());
        let badge = model::history_badge(&installed);
        assert_eq!(badge.tone, Tone::Success);
        assert_eq!(badge.icon, "object-select-symbolic");
    }
}
