use gtk::gdk;

const CSS: &str = "\
.status-badge { background-color: alpha(currentColor, 0.15); border-radius: 9999px; }
.updater-history .subtitle { opacity: 0.85; }
";

/// Called once, after the application starts.
pub fn install() {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(CSS);
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}
