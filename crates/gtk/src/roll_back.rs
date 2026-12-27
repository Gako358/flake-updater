use adw::prelude::*;
use flake_updater_contracts::status::{Action, RollBackChoice};

use crate::history::format_time;
use crate::model;

pub fn present(
    parent: &impl gtk::glib::object::IsA<gtk::Widget>,
    choices: &[RollBackChoice],
    on_choose: impl Fn(Action) + Clone + 'static,
) {
    let dialog = adw::Dialog::builder()
        .title("Choose a generation to restore")
        .content_width(420)
        .build();

    let list_box = gtk::ListBox::builder()
        .css_classes(["boxed-list"])
        .selection_mode(gtk::SelectionMode::None)
        .valign(gtk::Align::Start)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    for choice in choices {
        let row = adw::ActionRow::builder()
            .title(format!("Generation {}", choice.generation))
            .subtitle(subtitle(choice))
            .use_markup(false)
            .activatable(true)
            .build();
        row.set_tooltip_text(model::tooltip_text(&choice.tooltip, None).as_deref());
        let action = choice.action;
        let callback = on_choose.clone();
        let row_dialog = dialog.clone();
        row.connect_activated(move |_| {
            row_dialog.close();
            callback(action);
        });
        list_box.append(&row);
    }
    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .child(&list_box)
        .build();

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&scrolled));
    dialog.set_child(Some(&toolbar));
    dialog.present(Some(parent));
}

fn subtitle(choice: &RollBackChoice) -> String {
    let time = choice.created.map(format_time);
    let revision = choice
        .revision
        .as_ref()
        .map(|revision| revision.chars().take(7).collect());
    [time, revision]
        .into_iter()
        .flatten()
        .collect::<Vec<String>>()
        .join(" \u{b7} ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subtitle_leaves_out_what_is_unknown() {
        let mut choice = RollBackChoice {
            action: Action::RollBackTo(41),
            generation: 41,
            created: None,
            revision: Some("0123456789".to_string()),
            tooltip: String::new(),
        };
        assert_eq!(subtitle(&choice), "0123456");
        choice.created = Some(1_703_001_900);
        assert!(subtitle(&choice).ends_with(" \u{b7} 0123456"));
        choice.created = None;
        choice.revision = None;
        assert_eq!(subtitle(&choice), "");
    }
}
