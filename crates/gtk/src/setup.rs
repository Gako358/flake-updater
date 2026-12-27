use adw::prelude::*;
use flake_updater_contracts::status::Setup;
use gtk::glib;
use std::cell::RefCell;
use std::rc::Rc;

use crate::model;

const SETUP_BUSY_REASON: &str = "Unavailable while the folder search or check is running.";

/// The container plus every (widget, base tooltip text) pair whose tooltip
/// must gain or lose the busy reason when `set_busy` runs.
pub struct SetupWidgets {
    container: gtk::Widget,
    tooltips: Vec<(gtk::Widget, String)>,
}

impl SetupWidgets {
    pub fn container(&self) -> &gtk::Widget {
        &self.container
    }

    /// Sets sensitivity and every tooltip.
    pub fn set_busy(&self, busy: bool) {
        self.container.set_sensitive(model::controls_enabled(busy));
        let reason = busy.then_some(SETUP_BUSY_REASON);
        for (widget, text) in &self.tooltips {
            widget.set_tooltip_text(model::tooltip_text(text, reason).as_deref());
        }
    }
}

/// The typed folder is the only local state here; everything else comes from `Setup`.
pub fn build(
    window: &gtk::Window,
    setup: &Setup,
    typed_path: Rc<RefCell<String>>,
    on_choose: impl Fn(String, String) + Clone + 'static,
) -> SetupWidgets {
    let view = model::setup_view(setup);

    let container = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .build();
    let mut tooltips: Vec<(gtk::Widget, String)> = Vec::new();

    if !view.choices.is_empty() {
        // `ActionRow` only activates on click inside a `ListBox`, which is what
        // `PreferencesGroup` provides internally.
        let group = adw::PreferencesGroup::new();
        for choice in view.choices {
            let row = adw::ActionRow::builder()
                .title(&choice.label)
                .use_markup(false)
                .activatable(true)
                .build();
            tooltips.push((row.clone().upcast(), choice.tooltip.clone()));
            let callback = on_choose.clone();
            let path = choice.path.clone();
            let configuration = choice.configuration.clone();
            row.connect_activated(move |_| callback(path.clone(), configuration.clone()));
            group.add(&row);
        }
        container.append(&group);
    }

    if view.show_input {
        let input = setup
            .input
            .as_ref()
            .expect("show_input is only true when input is set");

        let entry = adw::EntryRow::builder()
            .title(&input.label)
            .text(typed_path.borrow().as_str())
            .build();
        let stored = typed_path.clone();
        entry.connect_changed(move |entry| {
            *stored.borrow_mut() = entry.text().to_string();
        });

        let submit = gtk::Button::builder().label(&input.submit).build();
        tooltips.push((submit.clone().upcast(), input.submit_tooltip.clone()));
        let submit_path = typed_path.clone();
        let submit_callback = on_choose.clone();
        submit.connect_clicked(move |_| {
            let path = model::normalize_path(&submit_path.borrow());
            submit_callback(path, String::new());
        });

        let browse = gtk::Button::builder().label(&input.browse).build();
        tooltips.push((browse.clone().upcast(), input.browse_tooltip.clone()));
        let browse_entry = entry.clone();
        let browse_window = window.clone();
        browse.connect_clicked(move |_| {
            let entry = browse_entry.clone();
            let window = browse_window.clone();
            glib::MainContext::default().spawn_local(async move {
                let dialog = gtk::FileDialog::new();
                if let Ok(file) = dialog.select_folder_future(Some(&window)).await
                    && let Some(path) = file.path()
                {
                    entry.set_text(&path.display().to_string());
                }
            });
        });

        let actions = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .build();
        actions.append(&submit);
        actions.append(&browse);

        container.append(&entry);
        container.append(&actions);
    }

    let widgets = SetupWidgets {
        container: container.upcast(),
        tooltips,
    };
    widgets.set_busy(view.busy);
    widgets
}
