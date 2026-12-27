mod badge;
mod client;
mod history;
mod model;
mod roll_back;
mod setup;
mod style;
mod summary;
mod window;

use adw::prelude::*;
use flake_updater_contracts::names::APP_ID;
use gtk::glib;
use std::cell::RefCell;

fn main() -> glib::ExitCode {
    let app = adw::Application::builder().application_id(APP_ID).build();

    // The daemon opens this app by D-Bus activation, which re-fires `activate`
    // on the already-running primary instance, so the window and client are built once.
    let instance: RefCell<Option<window::Ui>> = RefCell::new(None);
    app.connect_activate(move |app| {
        if let Some(ui) = instance.borrow().as_ref() {
            ui.present();
            return;
        }
        style::install();
        let ui = window::Ui::build(app);
        ui.present();
        glib::MainContext::default().spawn_local(ui.clone().start());
        *instance.borrow_mut() = Some(ui);
    });

    app.run()
}
