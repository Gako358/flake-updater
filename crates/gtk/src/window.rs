use adw::prelude::*;
use flake_updater_contracts::status::{
    Action, ButtonStyle, Cleanup, Phase, Popup, Status, Summary,
};
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::client::Client;
use crate::model::{self, ButtonAction, CleanupSelection, DisplayAction, DisplayButton};

struct Inner {
    app: adw::Application,
    window: adw::ApplicationWindow,
    root: gtk::Box,
    client: RefCell<Option<Client>>,
    cleanup: RefCell<CleanupSelection>,
    status: RefCell<Option<Status>>,
    show_summary: Cell<bool>,
    setup_path: Rc<RefCell<String>>,
    // The widgets kept across a status update that leaves the page, the
    // buttons, the setup choices and the clean-up offer unchanged.
    structure: RefCell<Option<model::Structure>>,
    title_label: RefCell<Option<gtk::Label>>,
    message_label: RefCell<Option<gtk::Label>>,
    details_label: RefCell<Option<gtk::Label>>,
    progress_bar: RefCell<Option<gtk::ProgressBar>>,
    cleanup_choice_label: RefCell<Option<gtk::Label>>,
    setup_container: RefCell<Option<gtk::Widget>>,
}

#[derive(Clone)]
pub struct Ui(Rc<Inner>);

impl Ui {
    pub fn build(app: &adw::Application) -> Ui {
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_top(18)
            .margin_bottom(18)
            .margin_start(18)
            .margin_end(18)
            .build();
        let scrolled = gtk::ScrolledWindow::builder()
            .child(&root)
            .vexpand(true)
            .build();
        let header = adw::HeaderBar::new();
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        toolbar.set_content(Some(&scrolled));
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Flake Updater")
            .default_width(420)
            .default_height(320)
            .content(&toolbar)
            .build();

        let ui = Ui(Rc::new(Inner {
            app: app.clone(),
            window: window.clone(),
            root,
            client: RefCell::new(None),
            cleanup: RefCell::new(CleanupSelection::default()),
            status: RefCell::new(None),
            show_summary: Cell::new(false),
            setup_path: Rc::new(RefCell::new(String::new())),
            structure: RefCell::new(None),
            title_label: RefCell::new(None),
            message_label: RefCell::new(None),
            details_label: RefCell::new(None),
            progress_bar: RefCell::new(None),
            cleanup_choice_label: RefCell::new(None),
            setup_container: RefCell::new(None),
        }));

        let close_ui = ui.clone();
        window.connect_close_request(move |_| {
            close_ui.hide_and_quit();
            glib::Propagation::Stop
        });

        let key_ui = ui.clone();
        let controller = gtk::EventControllerKey::new();
        controller.connect_key_pressed(move |_, keyval, _, _| {
            if keyval == gdk::Key::Escape {
                key_ui.hide_and_quit();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        window.add_controller(controller);

        ui.show_connecting();
        ui
    }

    pub fn present(&self) {
        self.0.window.present();
    }

    pub async fn start(self) {
        // U6: a daemon the systemd unit conditions off for this user never answers,
        // so the client needs its own deadline rather than trusting bus activation.
        let answered = Rc::new(Cell::new(false));
        let timeout_ui = self.clone();
        let timeout_answered = answered.clone();
        glib::MainContext::default().spawn_local(async move {
            glib::timeout_future(std::time::Duration::from_secs(10)).await;
            if !timeout_answered.get() {
                timeout_ui.show_disabled();
            }
        });

        match Client::connect().await {
            Ok(client) => {
                answered.set(true);
                self.wire_client(client);
                self.refresh_initial().await;
            }
            Err(_) => {
                answered.set(true);
                self.show_disabled();
            }
        }
    }

    fn wire_client(&self, client: Client) {
        let status_ui = self.clone();
        client.connect_status_changed(move |status| status_ui.apply_status(status));
        let owner_ui = self.clone();
        client.connect_owner_changed(move || owner_ui.on_owner_changed());
        *self.0.client.borrow_mut() = Some(client);
    }

    async fn refresh_initial(&self) {
        let Some(client) = self.client() else {
            self.show_disabled();
            return;
        };
        match client.get_status().await {
            Ok(status) if status.popup == Popup::None => {
                let _ = client.invoke(Action::Show).await;
            }
            Ok(status) => self.apply_status(status),
            Err(_) => self.show_disabled(),
        }
    }

    fn on_owner_changed(&self) {
        let ui = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let Some(client) = ui.client() else { return };
            if !client.has_owner() {
                return;
            }
            match client.get_status().await {
                Ok(status) => ui.apply_status(status),
                Err(_) => ui.show_disabled(),
            }
        });
    }

    fn client(&self) -> Option<Client> {
        self.0.client.borrow().clone()
    }

    fn hide_and_quit(&self) {
        // Hide at once so closing feels immediate, but the daemon only
        // clears `popup` once it sees `hide`, so quitting must wait for that
        // answer (bounded, in case it never comes) instead of racing ahead of it.
        self.0.window.set_visible(false);
        let Some(client) = self.client() else {
            self.0.app.quit();
            return;
        };

        // `hold()` returns a guard that releases on drop (gio has no bare
        // `release()`); sharing it keeps the application alive until both
        // branches below are done with it.
        let guard = Rc::new(self.0.app.hold());
        let answered = Rc::new(Cell::new(false));

        let timeout_app = self.0.app.clone();
        let timeout_answered = answered.clone();
        let timeout_guard = guard.clone();
        glib::MainContext::default().spawn_local(async move {
            glib::timeout_future(std::time::Duration::from_secs(5)).await;
            if !timeout_answered.replace(true) {
                timeout_app.quit();
            }
            drop(timeout_guard);
        });

        let call_app = self.0.app.clone();
        glib::MainContext::default().spawn_local(async move {
            let _ = client.invoke(Action::Hide).await;
            if !answered.replace(true) {
                call_app.quit();
            }
            drop(guard);
        });
    }

    fn apply_status(&self, status: Status) {
        self.0
            .cleanup
            .borrow_mut()
            .sync(status.phase, status.cleanup.as_ref());
        if status.phase != Phase::Done || status.summary.is_none() {
            self.0.show_summary.set(false);
        }
        let popup_none = status.popup == Popup::None;
        *self.0.status.borrow_mut() = Some(status);
        self.render();
        // D11: closing never cancels anything, but an update that finished or an
        // elsewhere-closed popup both report popup none, and the app has no reason
        // to keep running in either case.
        if popup_none {
            self.0.app.quit();
        }
    }

    fn show_connecting(&self) {
        self.clear();
        let page = adw::StatusPage::builder()
            .title("Flake Updater")
            .description("Connecting to the updater.")
            .build();
        self.0.root.append(&page);
    }

    fn show_disabled(&self) {
        self.clear();
        let page = adw::StatusPage::builder()
            .title("Not available")
            .description("The updater is not enabled for this user.")
            .build();
        self.0.root.append(&page);
    }

    fn clear(&self) {
        while let Some(child) = self.0.root.first_child() {
            self.0.root.remove(&child);
        }
        // Every stored widget reference and the structure it was built for
        // become stale the moment the tree is emptied; without this, a later
        // status update that happens to compute an equal `Structure` would
        // skip rebuilding and update text on now-detached widgets instead.
        *self.0.structure.borrow_mut() = None;
        *self.0.title_label.borrow_mut() = None;
        *self.0.message_label.borrow_mut() = None;
        *self.0.details_label.borrow_mut() = None;
        *self.0.progress_bar.borrow_mut() = None;
        *self.0.cleanup_choice_label.borrow_mut() = None;
        *self.0.setup_container.borrow_mut() = None;
    }

    fn render(&self) {
        let Some(status) = self.0.status.borrow().clone() else {
            return;
        };
        let structure =
            model::structure(&status, self.0.show_summary.get(), &self.0.cleanup.borrow());
        let changed = self.0.structure.borrow().as_ref() != Some(&structure);
        if changed {
            self.rebuild(&status);
            *self.0.structure.borrow_mut() = Some(structure);
        } else {
            self.update_in_place(&status);
        }
    }

    /// Only called when the page, the buttons, the setup choices or the
    /// clean-up offer actually changed shape. Tears down and recreates every
    /// widget, so anything keyed only to a status update (an in-flight
    /// click, typed setup text, keyboard focus) must come through here rarely.
    fn rebuild(&self, status: &Status) {
        self.clear();
        let root = self.0.root.clone();

        let title = gtk::Label::builder()
            .label(&status.view.title)
            .css_classes(["title-1"])
            .halign(gtk::Align::Start)
            .wrap(true)
            .build();
        root.append(&title);
        *self.0.title_label.borrow_mut() = Some(title);

        let message = gtk::Label::builder()
            .label(&status.view.message)
            .halign(gtk::Align::Start)
            .wrap(true)
            .build();
        root.append(&message);
        *self.0.message_label.borrow_mut() = Some(message);

        if !status.view.details.is_empty() {
            let details = gtk::Label::builder()
                .label(status.view.details.join("\n"))
                .halign(gtk::Align::Start)
                .wrap(true)
                .build();
            root.append(&details);
            *self.0.details_label.borrow_mut() = Some(details);
        }

        if let Some(progress) = &status.view.progress {
            let bar = gtk::ProgressBar::builder()
                .fraction(f64::from(progress.percent) / 100.0)
                .text(&progress.text)
                .show_text(true)
                .build();
            root.append(&bar);
            *self.0.progress_bar.borrow_mut() = Some(bar);
        }

        if let Some(setup) = &status.setup {
            let setup_widget = self.build_setup(setup);
            root.append(&setup_widget);
            *self.0.setup_container.borrow_mut() = Some(setup_widget);
        }

        if let Some(cleanup) = &status.cleanup {
            root.append(&self.build_cleanup(cleanup));
        }

        if status.phase == Phase::Done
            && self.0.show_summary.get()
            && let Some(summary) = &status.summary
        {
            root.append(&self.build_summary(summary));
        }

        let buttons =
            model::build_buttons(&status.view.buttons, status.phase, status.summary.is_some());
        let (local, rest) = model::split_local(buttons, status.phase);
        root.append(&self.build_button_row(&rest));
        if !local.is_empty() {
            root.append(&self.build_button_row(&local));
        }
    }

    /// The page shape is unchanged, so only the text and numbers on the
    /// existing widgets need to move; nothing is destroyed, which is what
    /// keeps a queued click (e.g. Cancel) and the setup/clean-up widgets'
    /// keyboard focus alive.
    fn update_in_place(&self, status: &Status) {
        if let Some(title) = self.0.title_label.borrow().as_ref() {
            title.set_label(&status.view.title);
        }
        if let Some(message) = self.0.message_label.borrow().as_ref() {
            message.set_label(&status.view.message);
        }
        if let Some(details) = self.0.details_label.borrow().as_ref() {
            details.set_label(&status.view.details.join("\n"));
        }
        if let (Some(bar), Some(progress)) =
            (self.0.progress_bar.borrow().as_ref(), &status.view.progress)
        {
            bar.set_fraction(f64::from(progress.percent) / 100.0);
            bar.set_text(Some(&progress.text));
        }
        if let (Some(label), Some(cleanup)) = (
            self.0.cleanup_choice_label.borrow().as_ref(),
            &status.cleanup,
        ) {
            label.set_label(&model::cleanup_choice_text(
                cleanup,
                &self.0.cleanup.borrow(),
            ));
        }
        // `busy` is not part of `Structure`, since it changes on its own (a
        // search finishing) without the choices or the buttons changing, and
        // rebuilding just for that would cost the typed path its focus.
        if let (Some(widget), Some(setup)) =
            (self.0.setup_container.borrow().as_ref(), &status.setup)
        {
            widget.set_sensitive(model::controls_enabled(setup.busy));
        }
    }

    fn build_setup(&self, setup: &flake_updater_contracts::status::Setup) -> gtk::Widget {
        let typed_path = self.0.setup_path.clone();
        let ui = self.clone();
        let on_choose = move |path: String, configuration: String| {
            if let Some(client) = ui.client() {
                glib::MainContext::default().spawn_local(async move {
                    let _ = client.choose(&path, &configuration).await;
                });
            }
        };
        let window = self.0.window.upcast_ref::<gtk::Window>();
        crate::setup::build(window, setup, typed_path, on_choose)
    }

    fn build_cleanup(&self, cleanup: &Cleanup) -> gtk::Widget {
        // The generation count is already in `view.details`; don't show it twice.
        let container = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .build();

        let state = self.0.cleanup.borrow().clone();
        let check = gtk::CheckButton::builder()
            .label(&cleanup.label)
            .active(state.checked)
            .build();
        let ui = self.clone();
        let cleanup_owned = cleanup.clone();
        check.connect_toggled(move |button| {
            let mut selection = ui.0.cleanup.borrow_mut();
            if button.is_active() {
                selection.check(&cleanup_owned);
            } else {
                selection.uncheck();
            }
            drop(selection);
            ui.render();
        });
        container.append(&check);

        if state.checked {
            let note = gtk::Label::builder()
                .label(&cleanup.note)
                .wrap(true)
                .halign(gtk::Align::Start)
                .build();
            container.append(&note);

            let current = state.keep.unwrap_or(cleanup.keep);
            let text = model::cleanup_choice_text(cleanup, &state);

            let selector = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(6)
                .build();
            let minus = gtk::Button::builder()
                .icon_name("list-remove-symbolic")
                .tooltip_text("Keep fewer generations")
                .build();
            minus.update_property(&[gtk::accessible::Property::Label("Keep fewer generations")]);
            let label = gtk::Label::new(Some(&text));
            *self.0.cleanup_choice_label.borrow_mut() = Some(label.clone());
            let plus = gtk::Button::builder()
                .icon_name("list-add-symbolic")
                .tooltip_text("Keep more generations")
                .build();
            plus.update_property(&[gtk::accessible::Property::Label("Keep more generations")]);

            let minus_ui = self.clone();
            let minus_choices = cleanup.choices.clone();
            minus.connect_clicked(move |_| {
                let mut selection = minus_ui.0.cleanup.borrow_mut();
                let next = model::step_keep(&minus_choices, selection.keep.unwrap_or(current), -1);
                selection.set_keep(next);
                drop(selection);
                minus_ui.render();
            });

            let plus_ui = self.clone();
            let plus_choices = cleanup.choices.clone();
            plus.connect_clicked(move |_| {
                let mut selection = plus_ui.0.cleanup.borrow_mut();
                let next = model::step_keep(&plus_choices, selection.keep.unwrap_or(current), 1);
                selection.set_keep(next);
                drop(selection);
                plus_ui.render();
            });

            selector.append(&minus);
            selector.append(&label);
            selector.append(&plus);
            container.append(&selector);
        }

        container.upcast()
    }

    fn build_summary(&self, summary: &Summary) -> gtk::Widget {
        let text = model::summary_text(summary);
        let container = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .build();
        container.append(
            &gtk::Label::builder()
                .label(&text.size_line)
                .halign(gtk::Align::Start)
                .build(),
        );
        for line in text
            .package_lines
            .into_iter()
            .chain(text.commit_lines)
            .chain(text.failed_lines)
        {
            container.append(
                &gtk::Label::builder()
                    .label(line)
                    .halign(gtk::Align::Start)
                    .build(),
            );
        }
        if let Some(cleanup_line) = text.cleanup_line {
            container.append(
                &gtk::Label::builder()
                    .label(cleanup_line)
                    .halign(gtk::Align::Start)
                    .build(),
            );
        }
        container.upcast()
    }

    fn build_button_row(&self, buttons: &[DisplayButton]) -> gtk::Widget {
        let row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .halign(gtk::Align::End)
            .build();
        for button in buttons {
            match button {
                DisplayButton::Single(action) => row.append(&self.make_button(action)),
                DisplayButton::Later(group) => row.append(&self.make_later_menu(group)),
            }
        }
        row.upcast()
    }

    fn make_button(&self, display: &DisplayAction) -> gtk::Button {
        let button = gtk::Button::builder().label(&display.label).build();
        match display.style {
            ButtonStyle::Primary => button.add_css_class("suggested-action"),
            ButtonStyle::Destructive => {
                button.add_css_class("destructive-action");
            }
            ButtonStyle::Normal => {}
        }
        let ui = self.clone();
        let action = display.action.clone();
        button.connect_clicked(move |_| ui.activate(action.clone()));
        button
    }

    fn make_later_menu(&self, group: &[DisplayAction]) -> gtk::MenuButton {
        let popover_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .build();
        let popover = gtk::Popover::builder().child(&popover_box).build();
        for display in group {
            let item = gtk::Button::builder()
                .label(&display.label)
                .has_frame(false)
                .build();
            let ui = self.clone();
            let action = display.action.clone();
            let popover_ref = popover.clone();
            item.connect_clicked(move |_| {
                popover_ref.popdown();
                ui.activate(action.clone());
            });
            popover_box.append(&item);
        }
        gtk::MenuButton::builder()
            .label("Later")
            .popover(&popover)
            .build()
    }

    fn activate(&self, action: ButtonAction) {
        match action {
            // "Update now" sends `update`, or `update-clean-<keep>` when the checkbox is set.
            ButtonAction::Daemon(Action::Update) => {
                let action = self.0.cleanup.borrow().update_action();
                self.invoke(action);
            }
            ButtonAction::Daemon(action) => self.invoke(action),
            ButtonAction::ShowSummary => {
                self.0.show_summary.set(!self.0.show_summary.get());
                self.render();
            }
        }
    }

    fn invoke(&self, action: Action) {
        if let Some(client) = self.client() {
            glib::MainContext::default().spawn_local(async move {
                let _ = client.invoke(action).await;
            });
        }
    }
}
