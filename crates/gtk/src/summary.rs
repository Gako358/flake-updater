use adw::prelude::*;
use gtk::{gio, glib, pango};

use flake_updater_contracts::status::Summary;

use crate::model::{self, SummaryRow};

const LIST_MAX_HEIGHT: i32 = 240;
const ROW_INSET: i32 = 8;

/// A package name gets 9 of 20 equal columns, which is 45% of the row.
const NAME_COLUMNS: i32 = 9;
const VALUE_COLUMNS: i32 = 11;

pub fn build(summary: &Summary) -> gtk::Widget {
    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .build();
    root.append(&build_head(&model::summary_head(summary)));
    root.append(&build_list(model::summary_rows(summary)));
    root.upcast()
}

fn build_head(head: &model::SummaryHead) -> gtk::Widget {
    let container = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .build();
    // Without a closure, both are empty; skip the row rather than leaving
    // a blank line above `head.total`.
    if !head.counts.is_empty() || !head.size.is_empty() {
        let counts_line = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .build();
        counts_line.append(
            &gtk::Label::builder()
                .label(&head.counts)
                .halign(gtk::Align::Start)
                .hexpand(true)
                .use_markup(false)
                .build(),
        );
        counts_line.append(
            &gtk::Label::builder()
                .label(&head.size)
                .halign(gtk::Align::End)
                .use_markup(false)
                .build(),
        );
        container.append(&counts_line);
    }
    container.append(
        // Secondary text, not `dim-label`: that class is only about 3.3:1
        // contrast on a light background.
        &gtk::Label::builder()
            .label(&head.total)
            .halign(gtk::Align::Start)
            .css_classes(["caption"])
            .use_markup(false)
            .build(),
    );
    container.upcast()
}

/// `GtkListView`'s row adds this much theme padding (2 px above, 2 px
/// below) on top of whatever height is requested; subtract it so a
/// requested height renders at its intended total height.
const ROW_PADDING: i32 = 4;

fn row_height(row: &SummaryRow) -> i32 {
    match row {
        SummaryRow::Header(_) | SummaryRow::Package { .. } | SummaryRow::Unit(_) => {
            26 - ROW_PADDING
        }
        SummaryRow::Commit { .. } => 40 - ROW_PADDING,
        SummaryRow::Cleanup(_) => -1,
    }
}

fn accessible_label(row: &SummaryRow) -> String {
    match row {
        SummaryRow::Header(title) => (*title).to_string(),
        SummaryRow::Package { full, .. } => full.clone(),
        SummaryRow::Commit { id, subject } => format!("{id} {subject}"),
        SummaryRow::Unit(text) | SummaryRow::Cleanup(text) => text.clone(),
    }
}

fn build_row_widget(row: &SummaryRow) -> gtk::Widget {
    match row {
        SummaryRow::Header(title) => gtk::Label::builder()
            .label(*title)
            .halign(gtk::Align::Start)
            .css_classes(["heading"])
            .build()
            .upcast(),
        SummaryRow::Package { name, value, .. } => {
            let grid = gtk::Grid::builder().column_homogeneous(true).build();
            let name_label = gtk::Label::builder()
                .label(name.as_str())
                .halign(gtk::Align::Start)
                .ellipsize(pango::EllipsizeMode::End)
                .use_markup(false)
                .build();
            let value_label = gtk::Label::builder()
                .label(value.as_str())
                .halign(gtk::Align::End)
                .margin_start(8)
                .ellipsize(pango::EllipsizeMode::End)
                .use_markup(false)
                .build();
            grid.attach(&name_label, 0, 0, NAME_COLUMNS, 1);
            grid.attach(&value_label, NAME_COLUMNS, 0, VALUE_COLUMNS, 1);
            grid.upcast()
        }
        SummaryRow::Commit { id, subject } => {
            let row_box = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(8)
                .build();
            let id_label = gtk::Label::builder()
                .label(id.as_str())
                .valign(gtk::Align::Start)
                .use_markup(false)
                .build();
            let subject_label = gtk::Label::builder()
                .label(subject.as_str())
                .halign(gtk::Align::Start)
                .hexpand(true)
                .wrap(true)
                .wrap_mode(pango::WrapMode::WordChar)
                .lines(2)
                .ellipsize(pango::EllipsizeMode::End)
                .use_markup(false)
                .build();
            row_box.append(&id_label);
            row_box.append(&subject_label);
            row_box.upcast()
        }
        SummaryRow::Unit(name) => gtk::Label::builder()
            .label(name.as_str())
            .halign(gtk::Align::Start)
            .ellipsize(pango::EllipsizeMode::End)
            .use_markup(false)
            .build()
            .upcast(),
        SummaryRow::Cleanup(text) => gtk::Label::builder()
            .label(text.as_str())
            .halign(gtk::Align::Start)
            .wrap(true)
            .use_markup(false)
            .build()
            .upcast(),
    }
}

fn build_list(rows: Vec<SummaryRow>) -> gtk::Widget {
    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    for row in rows {
        store.append(&glib::BoxedAnyObject::new(row));
    }
    let selection = gtk::NoSelection::new(Some(store));
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().expect("list item");
        item.set_child(Some(
            &gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .margin_start(ROW_INSET)
                .margin_end(ROW_INSET)
                .build(),
        ));
    });
    factory.connect_bind(|_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().expect("list item");
        let boxed = item
            .item()
            .and_downcast::<glib::BoxedAnyObject>()
            .expect("summary row");
        let row = boxed.borrow::<SummaryRow>();
        let placeholder = item
            .child()
            .and_downcast::<gtk::Box>()
            .expect("placeholder box");
        while let Some(child) = placeholder.first_child() {
            placeholder.remove(&child);
        }
        placeholder.set_height_request(row_height(&row));
        placeholder.append(&build_row_widget(&row));
        item.set_accessible_label(&accessible_label(&row));
    });
    let list_view = gtk::ListView::new(Some(selection), Some(factory));
    let scrolled = gtk::ScrolledWindow::builder()
        .css_classes(["card"])
        .overflow(gtk::Overflow::Hidden)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .max_content_height(LIST_MAX_HEIGHT)
        .propagate_natural_height(true)
        .child(&list_view)
        .build();
    scrolled.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flake_updater_contracts::status::{
        ChangeKind, CleanupResult, ClosureDiff, Commit, PackageChange,
    };

    fn summary_with_packages(count: usize) -> Summary {
        let packages = (0..count)
            .map(|i| PackageChange {
                name: format!("package-{i}"),
                kind: ChangeKind::Changed,
                old: vec!["1.0".to_string()],
                new: vec!["1.1".to_string()],
            })
            .collect();
        Summary {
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
                packages,
                old_size: 1024,
                new_size: 2048,
            }),
            downloaded_bytes: 0,
            failed_units: vec!["sshd.service".to_string()],
            cleanup: Some(CleanupResult {
                removed: 1,
                freed: None,
            }),
        }
    }

    fn summary_without_packages() -> Summary {
        Summary {
            old_revision: None,
            new_revision: "b".repeat(40),
            commits: Vec::new(),
            commits_total: 0,
            closure: None,
            downloaded_bytes: 0,
            failed_units: Vec::new(),
            cleanup: None,
        }
    }

    #[test]
    fn accessible_labels_hold_the_full_line() {
        let labels: Vec<String> = model::summary_rows(&summary_with_packages(1))
            .iter()
            .map(accessible_label)
            .collect();
        assert_eq!(
            labels,
            [
                "Packages",
                "package-0 1.0 -> 1.1",
                "Commits",
                "1234567 Bump nixpkgs",
                "Failed services",
                "sshd.service",
                "Removed 1 generation.",
            ]
        );
    }

    #[test]
    fn rows_and_heights_scale_from_zero_to_a_thousand_packages() {
        for count in [0usize, 6, 1000] {
            let summary = if count == 0 {
                summary_without_packages()
            } else {
                summary_with_packages(count)
            };
            let rows = model::summary_rows(&summary);
            let package_rows = rows
                .iter()
                .filter(|row| matches!(row, SummaryRow::Package { .. }))
                .count();
            assert_eq!(
                package_rows, count,
                "package row count for {count} packages"
            );
            for row in &rows {
                assert_ne!(
                    row_height(row),
                    0,
                    "row height for {count} packages must not be zero"
                );
            }
        }
    }
}
