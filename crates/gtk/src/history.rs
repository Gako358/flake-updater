use adw::prelude::*;
use gtk::glib;
use std::cell::Cell;

use flake_updater_contracts::history::HistoryEntry;

use crate::badge;
use crate::model::{self, Badge};

#[derive(Debug, PartialEq)]
enum Content {
    Message {
        icon: Option<&'static str>,
        title: &'static str,
    },
    Rows(Vec<Row>),
}

#[derive(Debug, PartialEq)]
struct Row {
    badge: Badge,
    title: &'static str,
    subtitle: String,
    details: String,
}

fn content(entries: Result<Vec<HistoryEntry>, String>) -> Content {
    match entries {
        // The raw error is not shown: it may contain daemon-internal detail
        // that is not meant for the user.
        Err(_) => Content::Message {
            icon: Some("dialog-error-symbolic"),
            title: "The history could not be read.",
        },
        Ok(entries) if entries.is_empty() => Content::Message {
            icon: None,
            title: "No updates have been installed yet.",
        },
        Ok(entries) => Content::Rows(entries.iter().map(row).collect()),
    }
}

fn row(entry: &HistoryEntry) -> Row {
    Row {
        badge: model::history_badge(entry),
        title: entry.title(),
        subtitle: subtitle(entry),
        details: entry.lines().join("\n"),
    }
}

pub fn present(
    parent: &impl glib::object::IsA<gtk::Widget>,
    entries: Result<Vec<HistoryEntry>, String>,
) {
    let dialog = adw::Dialog::builder()
        .title("History")
        .content_width(480)
        .content_height(600)
        .build();

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());

    let widget = match content(entries) {
        Content::Message { icon, title } => build_message(icon, title),
        Content::Rows(rows) => build_list(rows),
    };
    toolbar.set_content(Some(&widget));
    dialog.set_child(Some(&toolbar));
    dialog.present(Some(parent));
}

fn build_message(icon: Option<&str>, title: &str) -> gtk::Widget {
    let page = adw::StatusPage::builder().title(title).build();
    page.set_icon_name(icon);
    page.upcast()
}

fn build_list(rows: Vec<Row>) -> gtk::Widget {
    let list_box = gtk::ListBox::builder()
        .css_classes(["boxed-list", "updater-history"])
        .selection_mode(gtk::SelectionMode::None)
        .valign(gtk::Align::Start)
        .build();
    for row in rows {
        list_box.append(&build_row(row));
    }
    gtk::ScrolledWindow::builder()
        .vexpand(true)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .child(&list_box)
        .build()
        .upcast()
}

fn build_row(data: Row) -> gtk::Widget {
    let icon = gtk::Image::from_icon_name(data.badge.icon);
    icon.add_css_class(badge::tone_class(data.badge.tone));

    let row = adw::ExpanderRow::builder()
        .title(data.title)
        .subtitle(data.subtitle)
        .use_markup(false)
        .build();
    row.add_prefix(&icon);

    let details = data.details;
    let built = Cell::new(false);
    let detail_target = row.clone();
    row.connect_expanded_notify(move |expander| {
        if expander.is_expanded() && !built.replace(true) {
            // `ExpanderRow::add_row` does not inset its child the way an
            // Adwaita row insets its own title/subtitle; match that inset
            // here so the text isn't flush against the row's edge.
            let label = gtk::Label::builder()
                .label(&details)
                .wrap(true)
                .halign(gtk::Align::Start)
                .margin_start(12)
                .margin_end(12)
                .margin_top(12)
                .margin_bottom(12)
                .use_markup(false)
                .build();
            detail_target.add_row(&label);
        }
    });

    row.upcast()
}

fn subtitle(entry: &HistoryEntry) -> String {
    format!("{} \u{b7} {}", format_time(entry.time), entry.revisions())
}

pub(crate) fn format_time(unix_time: i64) -> String {
    glib::DateTime::from_unix_local(unix_time)
        .ok()
        .and_then(|time| time.format("%d %b %H:%M").ok())
        .map(|text| text.to_string())
        .unwrap_or_else(|| "unknown".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Tone;
    use flake_updater_contracts::history::{HistoryKind, HistoryResult};
    use flake_updater_contracts::status::Summary;

    fn summary() -> Summary {
        Summary {
            old_revision: Some("a".repeat(40)),
            new_revision: "b".repeat(40),
            commits: Vec::new(),
            commits_total: 0,
            closure: None,
            downloaded_bytes: 0,
            failed_units: Vec::new(),
            cleanup: None,
        }
    }

    fn entry(id: &str) -> HistoryEntry {
        HistoryEntry {
            id: id.to_string(),
            time: 1_703_001_900,
            kind: HistoryKind::Update,
            result: HistoryResult::Installed,
            summary: summary(),
            error: None,
        }
    }

    #[test]
    fn an_error_shows_a_fixed_message_without_the_raw_error() {
        assert_eq!(
            content(Err("/var/lib/secret: permission denied".to_string())),
            Content::Message {
                icon: Some("dialog-error-symbolic"),
                title: "The history could not be read.",
            }
        );
    }

    #[test]
    fn an_empty_history_says_so() {
        assert_eq!(
            content(Ok(Vec::new())),
            Content::Message {
                icon: None,
                title: "No updates have been installed yet.",
            }
        );
    }

    #[test]
    fn fifty_entries_become_fifty_rows_in_the_same_order() {
        let entries: Vec<HistoryEntry> = (0..50)
            .map(|i| {
                let mut entry = entry(&format!("op-{i}"));
                entry.summary.new_revision = format!("{i:07}");
                if i % 2 == 1 {
                    entry.result = HistoryResult::Failed;
                    entry.error = Some(format!("error {i}"));
                }
                entry
            })
            .collect();

        let Content::Rows(rows) = content(Ok(entries)) else {
            panic!("expected rows");
        };

        assert_eq!(rows.len(), 50);
        for (i, row) in rows.iter().enumerate() {
            let (title, tone, icon, details) = if i % 2 == 1 {
                (
                    "Update failed",
                    Tone::Error,
                    "dialog-error-symbolic",
                    format!("error {i}"),
                )
            } else {
                (
                    "Update installed",
                    Tone::Success,
                    "object-select-symbolic",
                    String::new(),
                )
            };
            assert_eq!(row.title, title, "row {i}");
            assert_eq!(row.badge, Badge { tone, icon }, "row {i}");
            assert_eq!(row.details, details, "row {i}");
            assert!(
                row.subtitle
                    .ends_with(&format!(" \u{b7} aaaaaaa -> {i:07}")),
                "row {i}: {}",
                row.subtitle
            );
        }
    }

    #[test]
    fn subtitle_combines_the_formatted_time_and_the_revisions() {
        let text = subtitle(&entry("op-1"));
        assert!(text.ends_with(&entry("op-1").revisions()));
        assert!(text.contains('\u{b7}'));
    }

    #[test]
    fn format_time_falls_back_on_an_impossible_timestamp() {
        assert_eq!(format_time(i64::MAX), "unknown");
    }
}
