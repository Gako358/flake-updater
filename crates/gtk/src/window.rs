use adw::prelude::*;
use flake_updater_contracts::status::{Action, ButtonStyle, Cleanup, Phase, Popup, Status};
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::client::Client;
use crate::model::{self, ActionGroups, ButtonAction, CleanupSelection, DisplayAction};

const HISTORY_TOOLTIP: &str = "Shows up to 50 recent updates, switches and roll backs.";
const HISTORY_SHORTCUT: &str = "Shortcut: Ctrl+H";
const LATER_MENU_TOOLTIP: &str = "Lets you choose when to be asked again. Nothing is installed.";
const MINUS_TOOLTIP: &str = "Keeps one generation fewer, so more can be removed.";
const PLUS_TOOLTIP: &str = "Keeps one generation more, so fewer may be removed.";

struct Inner {
    app: adw::Application,
    window: adw::ApplicationWindow,
    root: gtk::Box,
    client: RefCell<Option<Client>>,
    cleanup: RefCell<CleanupSelection>,
    status: RefCell<Option<Status>>,
    show_summary: Cell<bool>,
    history_request_in_flight: Cell<bool>,
    setup_path: Rc<RefCell<String>>,
    // The widgets kept across a status update that leaves the page, the
    // button groups, the setup choices and the clean-up offer unchanged.
    structure: RefCell<Option<model::Structure>>,
    badge: RefCell<Option<crate::badge::StatusBadge>>,
    title_label: RefCell<Option<gtk::Label>>,
    message_label: RefCell<Option<gtk::Label>>,
    warnings_label: RefCell<Option<gtk::Label>>,
    details_label: RefCell<Option<gtk::Label>>,
    progress_bar: RefCell<Option<gtk::ProgressBar>>,
    cleanup_choice_label: RefCell<Option<gtk::Label>>,
    setup_container: RefCell<Option<crate::setup::SetupWidgets>>,
}

#[derive(Clone)]
pub struct Ui(Rc<Inner>);

impl Ui {
    pub fn build(app: &adw::Application) -> Ui {
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(16)
            .margin_top(24)
            .margin_bottom(24)
            .margin_start(24)
            .margin_end(24)
            .build();
        let clamp = adw::Clamp::builder()
            .maximum_size(480)
            .valign(gtk::Align::Center)
            .child(&root)
            .build();
        let scrolled = gtk::ScrolledWindow::builder()
            .child(&clamp)
            .vexpand(true)
            .build();
        let header = adw::HeaderBar::new();
        let history_button = gtk::Button::builder()
            .icon_name("document-open-recent-symbolic")
            .build();
        history_button.set_tooltip_text(
            model::tooltip_text(HISTORY_TOOLTIP, Some(HISTORY_SHORTCUT)).as_deref(),
        );
        history_button.update_property(&[gtk::accessible::Property::Label("History")]);
        header.pack_end(&history_button);
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        toolbar.set_content(Some(&scrolled));
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Flake Updater")
            .default_width(480)
            .default_height(600)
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
            history_request_in_flight: Cell::new(false),
            setup_path: Rc::new(RefCell::new(String::new())),
            structure: RefCell::new(None),
            badge: RefCell::new(None),
            title_label: RefCell::new(None),
            message_label: RefCell::new(None),
            warnings_label: RefCell::new(None),
            details_label: RefCell::new(None),
            progress_bar: RefCell::new(None),
            cleanup_choice_label: RefCell::new(None),
            setup_container: RefCell::new(None),
        }));

        let history_ui = ui.clone();
        history_button.connect_clicked(move |_| history_ui.show_history());

        let close_ui = ui.clone();
        window.connect_close_request(move |_| {
            close_ui.hide_and_quit();
            glib::Propagation::Stop
        });

        let key_ui = ui.clone();
        let controller = gtk::EventControllerKey::new();
        controller.connect_key_pressed(move |_, keyval, _, state| {
            // AdwDialog (e.g. the history dialog) handles its own Escape;
            // the window must stay out of the way while one is open.
            if key_ui.0.window.visible_dialog().is_some() {
                return glib::Propagation::Proceed;
            }
            if keyval == gdk::Key::Escape {
                key_ui.hide_and_quit();
                return glib::Propagation::Stop;
            }
            if keyval == gdk::Key::h && state.contains(gdk::ModifierType::CONTROL_MASK) {
                key_ui.show_history();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(controller);

        ui.show_connecting();
        ui
    }

    pub fn present(&self) {
        self.0.window.present();
    }

    pub async fn start(self) {
        // A daemon the systemd unit conditions off for this user never answers,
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

    fn show_history(&self) {
        // Without this, a second click or Ctrl+H before the first reply lands
        // would start a second request and open a second dialog.
        if self.0.history_request_in_flight.get() || self.0.window.visible_dialog().is_some() {
            return;
        }
        self.0.history_request_in_flight.set(true);
        let ui = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let Some(client) = ui.client() else {
                ui.0.history_request_in_flight.set(false);
                return;
            };
            let entries = client
                .get_history()
                .await
                .map(model::newest_first)
                .map_err(|error| error.to_string());
            ui.0.history_request_in_flight.set(false);
            crate::history::present(ui.0.window.upcast_ref::<gtk::Widget>(), entries);
        });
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
        // Closing never cancels anything, but an update that finished or an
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
        *self.0.badge.borrow_mut() = None;
        *self.0.title_label.borrow_mut() = None;
        *self.0.message_label.borrow_mut() = None;
        *self.0.warnings_label.borrow_mut() = None;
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

    /// Only called when the page, the button groups, the setup choices or
    /// the clean-up offer actually changed shape. Tears down and recreates
    /// every widget, so anything keyed only to a status update (an
    /// in-flight click, typed setup text, keyboard focus) must come through
    /// here rarely.
    fn rebuild(&self, status: &Status) {
        self.clear();
        let root = self.0.root.clone();

        let header_row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(16)
            .valign(gtk::Align::Center)
            .build();
        let badge = crate::badge::StatusBadge::new(64);
        badge.set(&model::badge(status));
        header_row.append(badge.widget());
        *self.0.badge.borrow_mut() = Some(badge);

        // GtkLabel's natural (unconstrained) width defaults to its minimum
        // width request when wrapping, i.e. roughly its longest word, not
        // the full line; without overriding that, a wrapping label gets
        // squeezed to that minimum by neighbouring widgets (the badge here)
        // even though the row has plenty of free width left.
        let title = gtk::Label::builder()
            .label(&status.view.title)
            .css_classes(["title-2"])
            .halign(gtk::Align::Start)
            .hexpand(true)
            .wrap(true)
            .natural_wrap_mode(gtk::NaturalWrapMode::None)
            .build();
        header_row.append(&title);
        root.append(&header_row);
        *self.0.title_label.borrow_mut() = Some(title);

        let message = gtk::Label::builder()
            .label(&status.view.message)
            .halign(gtk::Align::Start)
            .wrap(true)
            .natural_wrap_mode(gtk::NaturalWrapMode::None)
            .build();
        root.append(&message);
        *self.0.message_label.borrow_mut() = Some(message);

        let (warnings, rest) = model::split_details(&status.view.details);

        if !warnings.is_empty() {
            let row = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(8)
                .build();
            let icon = gtk::Image::from_icon_name("dialog-warning-symbolic");
            icon.add_css_class("warning");
            icon.set_valign(gtk::Align::Start);
            row.append(&icon);
            let label = gtk::Label::builder()
                .label(warnings.join("\n"))
                .css_classes(["warning"])
                .halign(gtk::Align::Start)
                .wrap(true)
                .natural_wrap_mode(gtk::NaturalWrapMode::None)
                .build();
            row.append(&label);
            root.append(&row);
            *self.0.warnings_label.borrow_mut() = Some(label);
        }

        if !rest.is_empty() {
            let details = gtk::Label::builder()
                .label(rest.join("\n"))
                .halign(gtk::Align::Start)
                .wrap(true)
                .natural_wrap_mode(gtk::NaturalWrapMode::None)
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
            let setup_widgets = self.build_setup(setup);
            root.append(setup_widgets.container());
            *self.0.setup_container.borrow_mut() = Some(setup_widgets);
        }

        if let Some(cleanup) = &status.cleanup {
            root.append(&self.build_cleanup(cleanup));
        }

        if model::summary_visible(status, self.0.show_summary.get())
            && let Some(summary) = &status.summary
        {
            root.append(&crate::summary::build(summary));
        }

        let groups =
            model::group_actions(&status.view.buttons, status.phase, status.summary.is_some());
        root.append(&self.build_actions(&groups));
    }

    /// The page shape is unchanged, so only the text and numbers on the
    /// existing widgets need to move; nothing is destroyed, which is what
    /// keeps a queued click (e.g. Cancel) and the setup/clean-up widgets'
    /// keyboard focus alive.
    fn update_in_place(&self, status: &Status) {
        if let Some(badge) = self.0.badge.borrow().as_ref() {
            badge.set(&model::badge(status));
        }
        if let Some(title) = self.0.title_label.borrow().as_ref() {
            title.set_label(&status.view.title);
        }
        if let Some(message) = self.0.message_label.borrow().as_ref() {
            message.set_label(&status.view.message);
        }
        let (warnings, rest) = model::split_details(&status.view.details);
        if let Some(label) = self.0.warnings_label.borrow().as_ref() {
            label.set_label(&warnings.join("\n"));
        }
        if let Some(details) = self.0.details_label.borrow().as_ref() {
            details.set_label(&rest.join("\n"));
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
        if let (Some(widgets), Some(setup)) =
            (self.0.setup_container.borrow().as_ref(), &status.setup)
        {
            widgets.set_busy(setup.busy);
        }
    }

    fn build_setup(
        &self,
        setup: &flake_updater_contracts::status::Setup,
    ) -> crate::setup::SetupWidgets {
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
        check.set_tooltip_text(model::tooltip_text(&cleanup.tooltip, None).as_deref());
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
                .build();
            minus.set_tooltip_text(model::tooltip_text(MINUS_TOOLTIP, None).as_deref());
            minus.update_property(&[gtk::accessible::Property::Label("Keep fewer generations")]);
            let label = gtk::Label::new(Some(&text));
            *self.0.cleanup_choice_label.borrow_mut() = Some(label.clone());
            let plus = gtk::Button::builder()
                .icon_name("list-add-symbolic")
                .build();
            plus.set_tooltip_text(model::tooltip_text(PLUS_TOOLTIP, None).as_deref());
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

    /// Lays out the action groups: the primary button full width, the main
    /// group (and the `Later` menu, if any) two per row when every label
    /// fits and one per row otherwise, local actions under their own
    /// "Local changes" label, and the footer quiet and centred.
    fn build_actions(&self, groups: &ActionGroups) -> gtk::Widget {
        let container = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .build();

        if let Some(primary) = &groups.primary {
            // `make_button` already adds `suggested-action` from the style;
            // the primary button also gets `pill`.
            let button = self.make_button(primary);
            button.add_css_class("pill");
            container.append(&button);
        }

        if !groups.main.is_empty() || !groups.later.is_empty() {
            // `gtk::FlowBox` wraps every child in a `FlowBoxChild`, which
            // pads it a few pixels (so it no longer lines up with the
            // primary button above) and is itself a separate Tab stop.
            // A `Grid` attaches the buttons directly, with neither problem.
            let mut labels: Vec<&str> = groups
                .main
                .iter()
                .map(|action| action.label.as_str())
                .collect();
            if !groups.later.is_empty() {
                labels.push("Later");
            }
            let columns: i32 = if model::main_labels_fit_two_columns(&labels) {
                2
            } else {
                1
            };
            let grid = gtk::Grid::builder()
                .column_homogeneous(true)
                .row_homogeneous(true)
                .column_spacing(8)
                .row_spacing(8)
                .build();
            let mut index: i32 = 0;
            for action in &groups.main {
                grid.attach(
                    &self.make_button(action),
                    index % columns,
                    index / columns,
                    1,
                    1,
                );
                index += 1;
            }
            if !groups.later.is_empty() {
                grid.attach(
                    &self.make_later_menu(&groups.later),
                    index % columns,
                    index / columns,
                    1,
                    1,
                );
            }
            container.append(&grid);
        }

        if !groups.local.is_empty() {
            let local_box = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(8)
                .build();
            local_box.append(
                &gtk::Label::builder()
                    .label("Local changes")
                    .halign(gtk::Align::Start)
                    .css_classes(["heading"])
                    .build(),
            );
            let row = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(8)
                .homogeneous(true)
                .build();
            for action in &groups.local {
                row.append(&self.make_button(action));
            }
            local_box.append(&row);
            container.append(&local_box);
        }

        if !groups.footer.is_empty() {
            let row = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(8)
                .halign(gtk::Align::Center)
                .build();
            for action in &groups.footer {
                let button = self.make_button(action);
                button.add_css_class("flat");
                row.append(&button);
            }
            container.append(&row);
        }

        container.upcast()
    }

    fn make_button(&self, display: &DisplayAction) -> gtk::Button {
        let button = gtk::Button::builder().label(&display.label).build();
        button.set_tooltip_text(model::tooltip_text(&display.tooltip, None).as_deref());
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
            item.set_tooltip_text(model::tooltip_text(&display.tooltip, None).as_deref());
            let ui = self.clone();
            let action = display.action.clone();
            let popover_ref = popover.clone();
            item.connect_clicked(move |_| {
                popover_ref.popdown();
                ui.activate(action.clone());
            });
            popover_box.append(&item);
        }
        let menu_button = gtk::MenuButton::builder()
            .label("Later")
            .popover(&popover)
            .build();
        menu_button.set_tooltip_text(model::tooltip_text(LATER_MENU_TOOLTIP, None).as_deref());
        menu_button
    }

    fn activate(&self, action: ButtonAction) {
        match action {
            // "Update now" sends `update`, or `update-clean-<keep>` when the checkbox is set.
            ButtonAction::Daemon(Action::Update) => {
                let action = self.0.cleanup.borrow().update_action();
                self.invoke(action);
            }
            ButtonAction::Daemon(Action::RollBack) => self.roll_back(),
            ButtonAction::Daemon(action) => self.invoke(action),
            ButtonAction::ShowSummary => {
                self.0.show_summary.set(!self.0.show_summary.get());
                self.render();
            }
        }
    }

    fn roll_back(&self) {
        let choices = self
            .0
            .status
            .borrow()
            .as_ref()
            .map(|status| status.roll_back_choices.clone())
            .unwrap_or_default();
        if choices.is_empty() {
            self.invoke(Action::RollBack);
            return;
        }
        let ui = self.clone();
        crate::roll_back::present(
            self.0.window.upcast_ref::<gtk::Widget>(),
            &choices,
            move |action| ui.invoke(action),
        );
    }

    fn invoke(&self, action: Action) {
        if let Some(client) = self.client() {
            glib::MainContext::default().spawn_local(async move {
                let _ = client.invoke(action).await;
            });
        }
    }
}
