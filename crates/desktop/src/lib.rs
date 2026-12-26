#![forbid(unsafe_code)]

mod conditions;
mod fullscreen;
mod notify;
mod session;

use std::path::PathBuf;

use chrono::{Local, TimeZone};

pub use conditions::conditions;
pub use fullscreen::fullscreen;
pub use notify::Notifier;
pub use session::{
    close_panel, desktop, ensure_app, open_app, open_panel, reboot, resolve_ui, restart_panel,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopKind {
    None,
    Hyprland,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Desktop {
    pub kind: DesktopKind,
    pub hyprland_socket: Option<PathBuf>,
    pub ssh_auth_sock: Option<String>,
}

/// Next calendar day, 09:00 local.
pub fn tomorrow_morning(now: i64) -> i64 {
    let today = Local
        .timestamp_opt(now, 0)
        .single()
        .map(|time| time.date_naive())
        .unwrap_or_else(|| Local::now().date_naive());
    let tomorrow = today + chrono::Duration::days(1);
    let at_nine = tomorrow
        .and_hms_opt(9, 0, 0)
        .expect("09:00:00 is always a valid time of day");
    resolve_local(at_nine).timestamp()
}

pub fn local_time(time: i64) -> String {
    Local
        .timestamp_opt(time, 0)
        .single()
        .map(|time| time.format("%-d %b %H:%M").to_string())
        .unwrap_or_default()
}

fn resolve_local(naive: chrono::NaiveDateTime) -> chrono::DateTime<Local> {
    match Local.from_local_datetime(&naive) {
        chrono::LocalResult::Single(time) => time,
        chrono::LocalResult::Ambiguous(earliest, _) => earliest,
        chrono::LocalResult::None => Local.from_utc_datetime(&naive),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tomorrow_morning_is_the_next_day_at_nine() {
        // 2024-01-01 15:30:00 UTC, used only to build a fixed instant.
        let now = 1_704_122_200_i64;
        let next = tomorrow_morning(now);
        let formatted = Local
            .timestamp_opt(next, 0)
            .single()
            .unwrap()
            .format("%H:%M")
            .to_string();
        assert_eq!(formatted, "09:00");
        assert!(next > now);
    }

    #[test]
    fn local_time_formats_day_month_and_time() {
        let time = Local
            .with_ymd_and_hms(2024, 12, 19, 14, 5, 0)
            .single()
            .unwrap()
            .timestamp();
        assert_eq!(local_time(time), "19 Dec 14:05");
    }
}
