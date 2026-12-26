use serde::{Deserialize, Serialize};

use crate::status::{ChangeKind, ClosureDiff, Commit, PackageChange, Summary};

pub const MAX_HISTORY: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryKind {
    Update,
    Switch,
    RollBack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryResult {
    Installed,
    NextBoot,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: String,
    pub time: i64,
    pub kind: HistoryKind,
    pub result: HistoryResult,
    pub summary: Summary,
    pub error: Option<String>,
}

impl HistoryEntry {
    pub fn title(&self) -> &'static str {
        match (self.kind, self.result) {
            (HistoryKind::Update, HistoryResult::Installed) => "Update installed",
            (HistoryKind::Update, HistoryResult::NextBoot) => "Update installed for the next start",
            (HistoryKind::Update, HistoryResult::Failed) => "Update failed",
            (HistoryKind::Switch, HistoryResult::Installed) => "Changes installed",
            (HistoryKind::Switch, HistoryResult::NextBoot) => {
                "Changes installed for the next start"
            }
            (HistoryKind::Switch, HistoryResult::Failed) => "Switch failed",
            (HistoryKind::RollBack, HistoryResult::Installed) => "Previous system restored",
            (HistoryKind::RollBack, HistoryResult::NextBoot) => {
                "Previous system restored for the next start"
            }
            (HistoryKind::RollBack, HistoryResult::Failed) => "Roll back failed",
        }
    }

    pub fn revisions(&self) -> String {
        format!(
            "{} -> {}",
            short_revision(self.summary.old_revision.as_deref()),
            short_revision(Some(self.summary.new_revision.as_str()))
        )
    }

    pub fn lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(error) = &self.error {
            lines.push(error.clone());
        }
        lines.extend(self.summary.commits.iter().map(commit_line));
        if self.summary.closure.is_some() {
            lines.push(size_line(&self.summary));
            if let Some(closure) = &self.summary.closure {
                lines.extend(closure.packages.iter().map(package_line));
            }
        }
        lines.extend(
            self.summary
                .failed_units
                .iter()
                .map(|unit| format!("{unit} failed")),
        );
        lines
    }
}

fn short_revision(revision: Option<&str>) -> &str {
    match revision {
        Some(text) if !text.is_empty() => &text[..text.len().min(7)],
        _ => "unknown",
    }
}

pub fn reversed(summary: &Summary) -> Summary {
    Summary {
        old_revision: Some(summary.new_revision.clone()),
        new_revision: summary.old_revision.clone().unwrap_or_default(),
        commits: summary.commits.clone(),
        commits_total: summary.commits_total,
        closure: summary.closure.as_ref().map(reversed_closure),
        downloaded_bytes: 0,
        failed_units: Vec::new(),
        cleanup: None,
    }
}

fn reversed_closure(closure: &ClosureDiff) -> ClosureDiff {
    ClosureDiff {
        packages: closure.packages.iter().map(reversed_package).collect(),
        old_size: closure.new_size,
        new_size: closure.old_size,
    }
}

fn reversed_package(change: &PackageChange) -> PackageChange {
    let kind = match change.kind {
        ChangeKind::Added => ChangeKind::Removed,
        ChangeKind::Removed => ChangeKind::Added,
        ChangeKind::Changed => ChangeKind::Changed,
    };
    PackageChange {
        name: change.name.clone(),
        kind,
        old: change.new.clone(),
        new: change.old.clone(),
    }
}

pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub fn size_line(summary: &Summary) -> String {
    match &summary.closure {
        Some(closure) => format!(
            "{} -> {}",
            format_size(closure.old_size),
            format_size(closure.new_size)
        ),
        None => "Package sizes are unknown.".to_string(),
    }
}

pub fn package_line(change: &PackageChange) -> String {
    match change.kind {
        ChangeKind::Added => format!("{} added ({})", change.name, change.new.join(", ")),
        ChangeKind::Removed => format!("{} removed ({})", change.name, change.old.join(", ")),
        ChangeKind::Changed => format!(
            "{} {} -> {}",
            change.name,
            change.old.join(", "),
            change.new.join(", ")
        ),
    }
}

pub fn commit_line(commit: &Commit) -> String {
    let short = &commit.id[..commit.id.len().min(7)];
    format!("{short} {}", commit.subject)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_summary() -> Summary {
        Summary {
            old_revision: Some("a".repeat(40)),
            new_revision: "b".repeat(40),
            commits: vec![Commit {
                id: "1234567abcdef".to_string(),
                subject: "Bump nixpkgs".to_string(),
                author: "a".to_string(),
                time: 0,
            }],
            commits_total: 1,
            closure: Some(ClosureDiff {
                packages: vec![
                    PackageChange {
                        name: "hello".to_string(),
                        kind: ChangeKind::Changed,
                        old: vec!["2.12".to_string()],
                        new: vec!["2.13".to_string()],
                    },
                    PackageChange {
                        name: "added-pkg".to_string(),
                        kind: ChangeKind::Added,
                        old: Vec::new(),
                        new: vec!["1.0".to_string()],
                    },
                    PackageChange {
                        name: "removed-pkg".to_string(),
                        kind: ChangeKind::Removed,
                        old: vec!["1.0".to_string()],
                        new: Vec::new(),
                    },
                ],
                old_size: 1024,
                new_size: 2048,
            }),
            downloaded_bytes: 100,
            failed_units: vec!["example.service".to_string()],
            cleanup: None,
        }
    }

    fn entry(kind: HistoryKind, result: HistoryResult) -> HistoryEntry {
        HistoryEntry {
            id: "op-1".to_string(),
            time: 0,
            kind,
            result,
            summary: base_summary(),
            error: None,
        }
    }

    #[test]
    fn title_matches_every_row_of_the_table() {
        assert_eq!(
            entry(HistoryKind::Update, HistoryResult::Installed).title(),
            "Update installed"
        );
        assert_eq!(
            entry(HistoryKind::Update, HistoryResult::NextBoot).title(),
            "Update installed for the next start"
        );
        assert_eq!(
            entry(HistoryKind::Update, HistoryResult::Failed).title(),
            "Update failed"
        );
        assert_eq!(
            entry(HistoryKind::Switch, HistoryResult::Installed).title(),
            "Changes installed"
        );
        assert_eq!(
            entry(HistoryKind::Switch, HistoryResult::NextBoot).title(),
            "Changes installed for the next start"
        );
        assert_eq!(
            entry(HistoryKind::Switch, HistoryResult::Failed).title(),
            "Switch failed"
        );
        assert_eq!(
            entry(HistoryKind::RollBack, HistoryResult::Installed).title(),
            "Previous system restored"
        );
        assert_eq!(
            entry(HistoryKind::RollBack, HistoryResult::NextBoot).title(),
            "Previous system restored for the next start"
        );
        assert_eq!(
            entry(HistoryKind::RollBack, HistoryResult::Failed).title(),
            "Roll back failed"
        );
    }

    #[test]
    fn revisions_shortens_both_sides() {
        let mut summary = base_summary();
        summary.old_revision = Some("abc1234567".to_string());
        summary.new_revision = "def5678901".to_string();
        let entry = HistoryEntry {
            id: "op-1".to_string(),
            time: 0,
            kind: HistoryKind::Update,
            result: HistoryResult::Installed,
            summary,
            error: None,
        };
        assert_eq!(entry.revisions(), "abc1234 -> def5678");
    }

    #[test]
    fn revisions_is_unknown_when_missing_or_empty() {
        let mut summary = base_summary();
        summary.old_revision = None;
        summary.new_revision = String::new();
        let entry = HistoryEntry {
            id: "op-1".to_string(),
            time: 0,
            kind: HistoryKind::Update,
            result: HistoryResult::Installed,
            summary,
            error: None,
        };
        assert_eq!(entry.revisions(), "unknown -> unknown");
    }

    #[test]
    fn reversed_twice_returns_the_same_closure() {
        let summary = base_summary();
        let twice = reversed(&reversed(&summary));
        assert_eq!(twice.closure, summary.closure);
    }

    #[test]
    fn reversed_swaps_sizes_and_added_removed_but_keeps_the_commits() {
        let summary = base_summary();
        let flipped = reversed(&summary);
        assert_eq!(flipped.old_revision, Some(summary.new_revision.clone()));
        assert_eq!(flipped.new_revision, summary.old_revision.clone().unwrap());
        assert_eq!(flipped.commits, summary.commits);
        assert_eq!(flipped.downloaded_bytes, 0);
        assert!(flipped.failed_units.is_empty());
        assert!(flipped.cleanup.is_none());
        let closure = flipped.closure.unwrap();
        assert_eq!(closure.old_size, 2048);
        assert_eq!(closure.new_size, 1024);
        let added = closure
            .packages
            .iter()
            .find(|change| change.name == "removed-pkg")
            .unwrap();
        assert_eq!(added.kind, ChangeKind::Added);
        let removed = closure
            .packages
            .iter()
            .find(|change| change.name == "added-pkg")
            .unwrap();
        assert_eq!(removed.kind, ChangeKind::Removed);
    }

    #[test]
    fn history_kind_and_result_json_use_snake_case() {
        assert_eq!(
            serde_json::to_string(&HistoryKind::RollBack).unwrap(),
            "\"roll_back\""
        );
        assert_eq!(
            serde_json::to_string(&HistoryResult::NextBoot).unwrap(),
            "\"next_boot\""
        );
    }

    #[test]
    fn history_entry_round_trips_through_json() {
        let original = entry(HistoryKind::RollBack, HistoryResult::Failed);
        let json = serde_json::to_string(&original).unwrap();
        assert!(json.contains("\"kind\":\"roll_back\""));
        assert!(json.contains("\"result\":\"failed\""));
        let read_back: HistoryEntry = serde_json::from_str(&json).unwrap();
        assert_eq!(read_back, original);
    }

    #[test]
    fn format_size_picks_the_right_unit() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1536), "1.5 KiB");
        assert_eq!(
            format_size(12 * 1024 * 1024 * 1024 + 300 * 1024 * 1024),
            "12.3 GiB"
        );
    }

    #[test]
    fn size_line_is_unknown_without_a_closure() {
        let mut summary = base_summary();
        summary.closure = None;
        assert_eq!(size_line(&summary), "Package sizes are unknown.");
    }

    #[test]
    fn package_line_matches_each_kind() {
        let changed = PackageChange {
            name: "hello".to_string(),
            kind: ChangeKind::Changed,
            old: vec!["2.12".to_string()],
            new: vec!["2.13".to_string()],
        };
        assert_eq!(package_line(&changed), "hello 2.12 -> 2.13");
    }

    #[test]
    fn commit_line_shortens_the_id() {
        let commit = Commit {
            id: "1234567abcdef".to_string(),
            subject: "Bump nixpkgs".to_string(),
            author: "a".to_string(),
            time: 0,
        };
        assert_eq!(commit_line(&commit), "1234567 Bump nixpkgs");
    }
}
