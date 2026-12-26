use std::collections::HashMap;

use flake_updater_contracts::status::Progress;
use serde_json::Value;

const TYPE_BUILDS: i64 = 104;
const TYPE_BUILD: i64 = 105;
const TYPE_FILE_TRANSFER: i64 = 101;
const TYPE_FETCH_TREE: i64 = 112;

const RESULT_PROGRESS: i64 = 105;
const RESULT_SET_EXPECTED: i64 = 106;

const BUILD_WEIGHT: u64 = 20 * 1024 * 1024;
const MAX_ERROR_LINES: usize = 60;

#[derive(Default)]
struct Activity {
    activity_type: i64,
    done: u64,
    expected: u64,
    set_expected: u64,
    name: Option<String>,
}

pub(crate) struct Tracker {
    activities: HashMap<i64, Activity>,
    finished_done: HashMap<i64, u64>,
    set_expected_total: HashMap<i64, u64>,
    percent: u8,
    current_build: Option<String>,
    error_message: Option<String>,
    error_log: Vec<String>,
}

impl Tracker {
    pub(crate) fn new() -> Self {
        Self {
            activities: HashMap::new(),
            finished_done: HashMap::new(),
            set_expected_total: HashMap::new(),
            percent: 0,
            current_build: None,
            error_message: None,
            error_log: Vec::new(),
        }
    }

    pub(crate) fn downloaded_bytes(&self) -> u64 {
        self.done(TYPE_FILE_TRANSFER)
    }

    pub(crate) fn error_message(&self) -> Option<String> {
        self.error_message.clone()
    }

    pub(crate) fn error_log(&self) -> Vec<String> {
        self.error_log.clone()
    }

    /// Records a fixed progress step, keeping the running percent monotonic.
    pub(crate) fn mark(&mut self, percent: u8, text: impl Into<String>) -> Progress {
        self.percent = self.percent.max(percent);
        Progress {
            percent: self.percent,
            text: text.into(),
        }
    }

    /// Parses one `@nix ...` log line. Anything not matching the known shape
    /// is ignored rather than failing: unprefixed text, bad JSON, unknown
    /// actions or activity types, and fields of the wrong type.
    pub(crate) fn process_line(&mut self, line: &str) -> Option<Progress> {
        let rest = line.strip_prefix("@nix ")?;
        let value: Value = serde_json::from_str(rest).ok()?;
        match value.get("action")?.as_str()? {
            "start" => self.handle_start(&value),
            "stop" => self.handle_stop(&value),
            "result" => self.handle_result(&value),
            "msg" => self.handle_msg(&value),
            _ => None,
        }
    }

    fn handle_start(&mut self, value: &Value) -> Option<Progress> {
        let id = value.get("id")?.as_i64()?;
        let activity_type = value.get("type")?.as_i64()?;
        let mut activity = Activity {
            activity_type,
            ..Activity::default()
        };
        if activity_type == TYPE_BUILD {
            let drv = value
                .get("fields")
                .and_then(Value::as_array)
                .and_then(|fields| fields.first())
                .and_then(Value::as_str);
            activity.name = drv.map(derive_build_name);
            // Nix 2.35.6 never sends a progress result for a Build
            // activity, only start and stop, so the name must be taken
            // here rather than waiting for a result that never comes.
            self.current_build = activity.name.clone();
        }
        self.activities.insert(id, activity);
        Some(self.snapshot())
    }

    fn handle_stop(&mut self, value: &Value) -> Option<Progress> {
        let id = value.get("id")?.as_i64()?;
        let activity = self.activities.remove(&id)?;
        *self
            .finished_done
            .entry(activity.activity_type)
            .or_insert(0) += activity.done;
        if activity.set_expected > 0 {
            let total = self
                .set_expected_total
                .entry(activity.activity_type)
                .or_insert(0);
            *total = total.saturating_sub(activity.set_expected);
        }
        if activity.activity_type == TYPE_BUILD && self.current_build == activity.name {
            self.current_build = self
                .activities
                .values()
                .find(|other| other.activity_type == TYPE_BUILD)
                .and_then(|other| other.name.clone());
        }
        Some(self.snapshot())
    }

    fn handle_result(&mut self, value: &Value) -> Option<Progress> {
        let id = value.get("id")?.as_i64()?;
        let result_type = value.get("type")?.as_i64()?;
        let fields = value.get("fields")?.as_array()?;
        match result_type {
            RESULT_PROGRESS => {
                let done = fields.first()?.as_u64()?;
                let expected = fields.get(1)?.as_u64()?;
                let activity = self.activities.get_mut(&id)?;
                activity.done = done;
                activity.expected = expected;
                if activity.activity_type == TYPE_BUILD {
                    self.current_build = activity.name.clone();
                }
                Some(self.snapshot())
            }
            RESULT_SET_EXPECTED => {
                let activity_type = fields.first()?.as_i64()?;
                let expected = fields.get(1)?.as_u64()?;
                if let Some(activity) = self.activities.get_mut(&id) {
                    activity.set_expected = expected;
                }
                self.set_expected_total.insert(activity_type, expected);
                Some(self.snapshot())
            }
            _ => None,
        }
    }

    fn handle_msg(&mut self, value: &Value) -> Option<Progress> {
        if value.get("level")?.as_i64()? != 0 {
            return None;
        }
        let clean = strip_ansi(value.get("msg")?.as_str()?);
        if self.error_message.is_none() {
            self.error_message = Some(clean.clone());
        }
        self.error_log.push(clean);
        if self.error_log.len() > MAX_ERROR_LINES {
            self.error_log.remove(0);
        }
        None
    }

    fn done(&self, activity_type: i64) -> u64 {
        let live: u64 = self
            .activities
            .values()
            .filter(|activity| activity.activity_type == activity_type)
            .map(|activity| activity.done)
            .sum();
        self.finished_done.get(&activity_type).copied().unwrap_or(0) + live
    }

    fn expected(&self, activity_type: i64) -> u64 {
        let live_expected: u64 = self
            .activities
            .values()
            .filter(|activity| activity.activity_type == activity_type)
            .map(|activity| activity.expected)
            .sum();
        let set_expected = self
            .set_expected_total
            .get(&activity_type)
            .copied()
            .unwrap_or(0);
        self.done(activity_type)
            .max(live_expected)
            .max(set_expected)
    }

    fn fetching(&self) -> bool {
        self.activities
            .values()
            .any(|activity| activity.activity_type == TYPE_FETCH_TREE)
    }

    fn snapshot(&mut self) -> Progress {
        let dl_done = self.done(TYPE_FILE_TRANSFER);
        let dl_expected = self.expected(TYPE_FILE_TRANSFER);
        let built = self.done(TYPE_BUILDS);
        let builds_expected = self.expected(TYPE_BUILDS);

        if dl_expected == 0 && builds_expected == 0 {
            let text = if self.fetching() {
                "Fetching inputs".to_string()
            } else {
                "Evaluating the configuration".to_string()
            };
            return self.mark(3, text);
        }

        let numerator = dl_done as f64 + BUILD_WEIGHT as f64 * built as f64;
        let denominator = dl_expected as f64 + BUILD_WEIGHT as f64 * builds_expected as f64;
        let fraction = numerator / denominator;
        let percent = (5.0 + 85.0 * fraction).floor().clamp(0.0, 90.0) as u8;

        let text = if dl_done < dl_expected {
            format!(
                "Downloading {} of {}",
                human_bytes(dl_done),
                human_bytes(dl_expected)
            )
        } else if let Some(name) = &self.current_build {
            format!(
                "Building {name} ({} of {})",
                built + 1,
                builds_expected.max(built + 1)
            )
        } else {
            "Evaluating the configuration".to_string()
        };

        self.mark(percent, text)
    }
}

fn derive_build_name(drv: &str) -> String {
    let base = drv.rsplit('/').next().unwrap_or(drv);
    let base = base.strip_suffix(".drv").unwrap_or(base);
    match base.split_once('-') {
        Some((_, rest)) if !rest.is_empty() => rest.to_string(),
        _ => base.to_string(),
    }
}

fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for next in chars.by_ref() {
                if next.is_ascii_alphabetic() {
                    break;
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_lines_are_ignored_without_panicking() {
        let mut tracker = Tracker::new();
        let malformed = [
            "no prefix at all",
            "@nix not json",
            r#"@nix {"action":"bogus","id":1}"#,
            r#"@nix {"action":"start"}"#,
            r#"@nix {"action":"result","fields":["oops"],"id":1,"type":105}"#,
            r#"@nix {"action":"stop","id":999}"#,
            r#"@nix {"action":"msg","level":"not-a-number","msg":"x"}"#,
        ];
        for line in malformed {
            assert_eq!(tracker.process_line(line), None);
        }
    }

    #[test]
    fn percent_never_decreases_across_a_mixed_sequence() {
        let mut tracker = Tracker::new();
        let lines = [
            r#"@nix {"action":"start","fields":[],"id":1,"level":0,"parent":0,"text":"","type":112}"#,
            "garbage between valid lines",
            r#"@nix {"action":"stop","id":1}"#,
            r#"@nix {"action":"start","fields":[],"id":2,"level":0,"parent":0,"text":"","type":101}"#,
            r#"@nix {"action":"result","fields":[0,2000000,1,0],"id":2,"type":105}"#,
            r#"@nix {"action":"result","fields":[2000000,2000000,1,0],"id":2,"type":105}"#,
            r#"@nix {"action":"stop","id":2}"#,
            r#"@nix {"action":"start","fields":[],"id":3,"level":0,"parent":0,"text":"","type":104}"#,
            r#"@nix {"action":"result","fields":[0,2,1,0],"id":3,"type":105}"#,
        ];
        let mut previous = 0u8;
        for line in lines {
            if let Some(progress) = tracker.process_line(line) {
                assert!(
                    progress.percent >= previous,
                    "percent went from {previous} to {}",
                    progress.percent
                );
                previous = progress.percent;
            }
        }
        assert_eq!(tracker.downloaded_bytes(), 2_000_000);
    }

    #[test]
    fn current_build_name_is_set_when_the_build_activity_starts() {
        let mut tracker = Tracker::new();
        tracker.process_line(
            r#"@nix {"action":"start","fields":[],"id":1,"level":0,"parent":0,"text":"","type":104}"#,
        );
        tracker.process_line(r#"@nix {"action":"result","fields":[0,1,1,0],"id":1,"type":105}"#);

        let progress = tracker
            .process_line(
                r#"@nix {"action":"start","fields":["/nix/store/abcdefghijklmnopqrstuvwxyz012345-hello-2.12.drv","",1,1],"id":2,"level":3,"parent":0,"text":"building hello","type":105}"#,
            )
            .unwrap();

        assert!(
            progress.text.contains("hello-2.12"),
            "expected the build name in the text, got {:?}",
            progress.text
        );
        assert!(
            !progress.text.contains("Evaluating"),
            "the text should not still say Evaluating once a build has started, got {:?}",
            progress.text
        );
    }

    #[test]
    fn stopping_the_current_build_shows_another_still_running_build() {
        let mut tracker = Tracker::new();
        tracker.process_line(
            r#"@nix {"action":"start","fields":[],"id":1,"level":0,"parent":0,"text":"","type":104}"#,
        );
        tracker.process_line(r#"@nix {"action":"result","fields":[0,2,1,0],"id":1,"type":105}"#);
        tracker.process_line(
            r#"@nix {"action":"start","fields":["/nix/store/abcdefghijklmnopqrstuvwxyz012345-hello-2.12.drv","",1,1],"id":2,"level":3,"parent":0,"text":"building hello","type":105}"#,
        );
        tracker.process_line(
            r#"@nix {"action":"start","fields":["/nix/store/bcdefghijklmnopqrstuvwxyz0123456a-world-1.0.drv","",1,1],"id":3,"level":3,"parent":0,"text":"building world","type":105}"#,
        );

        // id 3 (world) started last, so it is the current build; stopping
        // it while id 2 (hello) is still running must fall back to hello
        // rather than to "Evaluating the configuration".
        let progress = tracker
            .process_line(r#"@nix {"action":"stop","id":3}"#)
            .unwrap();

        assert!(
            progress.text.contains("hello-2.12"),
            "expected the still-running build in the text, got {:?}",
            progress.text
        );
        assert!(
            !progress.text.contains("Evaluating"),
            "a parallel build still running must not fall back to Evaluating, got {:?}",
            progress.text
        );
    }

    #[test]
    fn an_error_message_keeps_only_the_last_60_lines_with_ansi_stripped() {
        let mut tracker = Tracker::new();
        for index in 0..70 {
            let line = format!(
                r#"@nix {{"action":"msg","level":0,"msg":"\u001b[31merror {index}\u001b[0m"}}"#
            );
            assert_eq!(tracker.process_line(&line), None);
        }
        let log = tracker.error_log();
        assert_eq!(log.len(), MAX_ERROR_LINES);
        assert_eq!(log.first().unwrap(), "error 10");
        assert_eq!(log.last().unwrap(), "error 69");
        assert_eq!(tracker.error_message().unwrap(), "error 0");
    }
}
