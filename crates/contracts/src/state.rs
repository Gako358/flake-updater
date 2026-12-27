use serde::{Deserialize, Serialize};

use crate::activation::ActivationReport;
use crate::conditions::Conditions;
use crate::config::{Selection, TargetKind, Ui};
use crate::generations::GenerationSet;
use crate::history::HistoryEntry;
use crate::status::{
    Action, Blocker, CleanupResult, ClosureDiff, Commit, Failure, Phase, Popup, Progress, Relation,
    RunningSystem, Summary,
};

pub const STATE_SCHEMA: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Target {
    pub revision: String,
    pub commits: Vec<Commit>,
    pub commits_total: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationKind {
    #[default]
    Update,
    Test,
    Switch,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Operation {
    pub id: String,
    /// The ID of the roll back that runs or ran last for this operation.
    #[serde(default)]
    pub roll_back_id: Option<String>,
    /// The last activation whose report had `profile_changed`, which is the one the roll back record belongs to.
    #[serde(default)]
    pub recorded_id: Option<String>,
    #[serde(default)]
    pub kind: OperationKind,
    #[serde(default)]
    pub tree: Option<String>,
    pub target: Target,
    pub old_revision: Option<String>,
    pub toplevel: Option<String>,
    pub previous_toplevel: Option<String>,
    pub summary: Option<Summary>,
    pub roll_back_available: bool,
    pub rolled_back: bool,
    #[serde(default)]
    pub at_boot: bool,
    /// Set when this operation restores a chosen generation. Not an
    /// `OperationKind`, which the older daemon in that generation could not read.
    #[serde(default)]
    pub generation: Option<u32>,
}

/// Newest last, max 20.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActivationRecord {
    pub toplevel: String,
    pub revision: String,
    #[serde(default)]
    pub tree: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingBoot {
    pub boot_id: String,
    pub revision: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CleanupRun {
    pub operation_id: String,
    pub keep: u32,
    pub then_update: bool,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SetupState {
    pub folders: Vec<String>,
    pub path: String,
    pub configurations: Vec<String>,
    pub error: Option<String>,
    pub busy: bool,
}

/// Last search for the running commit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Search {
    pub toplevel: String,
    pub newest: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SetupOutcome {
    Ready(Selection),
    PickConfiguration { path: String, names: Vec<String> },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SetupError {
    Offline(String),
    Invalid(String),
}

/// The checkout's work that is not on the remote. `tree` identifies the content of the tracked files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalChanges {
    pub head: String,
    pub tree: String,
    pub changed: u32,
    pub unpushed: u32,
    pub untracked: u32,
}

/// `tree` is `None` when the files changed during the build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalSource {
    pub revision: String,
    pub tree: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub generations: Option<GenerationSet>,
    pub cleanup_run: Option<CleanupRun>,
    pub last_cleanup: Option<CleanupResult>,
    pub schema: u32,
    pub phase: Phase,
    pub popup: Popup,
    pub relation: Relation,
    pub running: Option<RunningSystem>,
    pub target: Option<Target>,
    pub blocker: Option<Blocker>,
    pub operation: Option<Operation>,
    /// A finished build with `ctx.review` that must be activated: see
    /// `Phase::Ready`.
    pub ready: bool,
    /// A copy of the last operation that changed the profile, offering a
    /// lasting roll back.
    pub rollback: Option<Operation>,
    pub failure: Option<Failure>,
    pub selection: Option<Selection>,
    pub searched: Option<Search>,
    pub boot_id: String,
    pub pending_boot: Option<PendingBoot>,
    pub restart_required: bool,
    pub skipped_revision: Option<String>,
    pub activations: Vec<ActivationRecord>,
    pub last_check: Option<i64>,
    pub last_check_error: Option<String>,
    pub next_check: i64,
    pub snoozed_until: Option<i64>,
    /// Persisted tree that passed the test.
    pub tested: Option<String>,
    #[serde(skip)]
    pub local: Option<LocalChanges>,
    #[serde(skip)]
    pub checking: bool,
    #[serde(skip)]
    pub cancelling: bool,
    #[serde(skip)]
    pub notified: bool,
    #[serde(skip)]
    pub awaiting_password: bool,
    #[serde(skip)]
    pub progress: Option<Progress>,
    #[serde(skip)]
    pub setup: SetupState,
    #[serde(skip)]
    pub password_agent: bool,
    #[serde(skip)]
    pub focus: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckReport {
    pub running: RunningSystem,
    pub relation: Relation,
    pub target: Option<Target>,
    pub blocker: Option<Blocker>,
    pub identified: Option<ActivationRecord>,
    pub searched: Option<Search>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BuildOutcome {
    pub toplevel: String,
    pub previous_toplevel: String,
    pub downloaded_bytes: u64,
    pub closure: Option<ClosureDiff>,
    #[serde(default)]
    pub local: Option<LocalSource>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum BuildFailure {
    Cancelled,
    Failed { message: String, log: Vec<String> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Fullscreen {
    NoDesktop,
    Active,
    Inactive,
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Started,
    Tick,
    Invoke(Action),
    CheckFinished(Result<CheckReport, String>),
    PrepareFinished(Result<Option<Blocker>, String>),
    BuildProgress(Progress),
    BuildFinished(Result<BuildOutcome, BuildFailure>),
    ActivationStarted,
    ActivationRefused {
        message: String,
        no_agent: bool,
    },
    ActivationReported {
        report: Option<ActivationReport>,
        current_toplevel: String,
        restart_required: bool,
    },
    Fullscreen(Fullscreen),
    NotificationClicked,
    GenerationsRead(Option<GenerationSet>),
    CleanupProgress(String),
    CleanupNotNeeded,
    FoldersFound(Vec<String>),
    Choose {
        path: String,
        configuration: String,
    },
    SetupChecked(Result<SetupOutcome, SetupError>),
    LocalInspected(Option<LocalChanges>),
    /// The system profile's toplevel, read for the lasting roll back offer.
    ProfileRead(Option<String>),
    /// The helper refused a roll back because the profile was changed
    /// another way.
    RollBackUnavailable {
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    Check {
        assume_revision: Option<String>,
    },
    Prepare {
        target: String,
    },
    Build {
        target: String,
    },
    InspectLocal,
    BuildLocal {
        test: bool,
    },
    CancelBuild,
    Activate {
        operation_id: String,
        toplevel: String,
        at_boot: bool,
    },
    RollBack {
        operation_id: String,
        failed_operation_id: String,
    },
    PollActivation {
        operation_id: String,
    },
    ProbeFullscreen,
    Notify {
        title: String,
        body: String,
    },
    CloseNotification,
    OpenApp,
    EnsureApp,
    ClosePanel,
    Reboot,
    RemoveOutLink,
    RestartDaemon,
    ReadGenerations,
    Clean {
        operation_id: String,
        keep: u32,
    },
    FindFolders,
    CheckFolder {
        path: String,
        configuration: String,
    },
    RecordHistory(Box<HistoryEntry>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Context {
    pub now: i64,
    pub tomorrow: i64,
    pub boot_id: String,
    pub fresh_id: String,
    pub interval_seconds: i64,
    /// Never `Auto`.
    pub ui: Ui,
    pub kind: TargetKind,
    pub preset: bool,
    pub selection_valid: bool,
    /// Whether a finished update stops at `ready` instead of activating.
    pub review: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusInfo {
    pub version: String,
    pub kind: TargetKind,
    pub preset: bool,
    /// The expected configuration.
    pub name: String,
    pub keep_generations: u32,
    pub last_check_text: Option<String>,
    pub conditions: Conditions,
    pub restart_after_install: bool,
    pub review: bool,
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn selection_round_trips_through_state_json() {
        let selection = Selection {
            checkout: Some(PathBuf::from("/etc/nixos")),
            remote: None,
            branch: "main".to_string(),
            flake_dir: Some("nested".to_string()),
            configuration: "my-host".to_string(),
            preset: true,
        };
        let state = State {
            selection: Some(selection),
            ..State::default()
        };

        let json = serde_json::to_string(&state).unwrap();
        let read_back: State = serde_json::from_str(&json).unwrap();
        assert_eq!(read_back.selection, state.selection);
    }

    #[test]
    fn state_default_skips_transient_fields() {
        let state = State::default();
        assert!(!state.checking);
        assert!(!state.awaiting_password);
        assert_eq!(state.setup, SetupState::default());
    }

    fn operation() -> Operation {
        Operation {
            id: "0123456789abcdef0123456789abcdef".to_string(),
            roll_back_id: None,
            recorded_id: None,
            kind: OperationKind::Update,
            tree: None,
            target: Target {
                revision: "deadbeef".to_string(),
                commits: Vec::new(),
                commits_total: 0,
            },
            old_revision: None,
            toplevel: None,
            previous_toplevel: None,
            summary: None,
            roll_back_available: false,
            rolled_back: false,
            at_boot: false,
            generation: None,
        }
    }

    #[test]
    fn old_state_loads_without_the_local_fields() {
        let json = r#"{
            "operation":{
                "id":"0123456789abcdef0123456789abcdef",
                "target":{"revision":"deadbeef","commits":[],"commits_total":0},
                "old_revision":null,"toplevel":null,"previous_toplevel":null,"summary":null,
                "roll_back_available":false,"rolled_back":false
            },
            "activations":[{"toplevel":"/nix/store/abc","revision":"deadbeef"}]
        }"#;
        let state: State = serde_json::from_str(json).unwrap();
        let operation = state.operation.unwrap();
        assert_eq!(operation.kind, OperationKind::Update);
        assert_eq!(operation.tree, None);
        assert_eq!(state.activations[0].tree, None);
        assert_eq!(state.tested, None);
        assert!(!state.ready);
        assert_eq!(state.rollback, None);
    }

    #[test]
    fn a_ready_state_is_saved_with_a_phase_older_daemons_know() {
        let state = State {
            phase: Phase::Available,
            ready: true,
            operation: Some(operation()),
            ..State::default()
        };

        let json = serde_json::to_string(&state).unwrap();
        assert!(json.contains("\"phase\":\"available\""));
        let read_back: State = serde_json::from_str(&json).unwrap();
        assert!(read_back.ready);
    }

    #[test]
    fn a_running_test_is_saved_with_a_phase_older_daemons_know() {
        let mut test_operation = operation();
        test_operation.kind = OperationKind::Test;
        let state = State {
            phase: Phase::Building,
            operation: Some(test_operation),
            ..State::default()
        };

        let json = serde_json::to_string(&state).unwrap();
        assert!(json.contains("\"phase\":\"building\""));
        let read_back: State = serde_json::from_str(&json).unwrap();
        assert_eq!(read_back.operation.unwrap().kind, OperationKind::Test);
    }

    #[test]
    fn operation_without_roll_back_id_loads_as_none() {
        let json = r#"{
            "id":"0123456789abcdef0123456789abcdef",
            "target":{"revision":"deadbeef","commits":[],"commits_total":0},
            "old_revision":null,"toplevel":null,"previous_toplevel":null,"summary":null,
            "roll_back_available":false,"rolled_back":false
        }"#;
        let read_back: Operation = serde_json::from_str(json).unwrap();
        assert_eq!(read_back.roll_back_id, None);
        assert_eq!(read_back.recorded_id, None);
    }

    #[test]
    fn operation_roll_back_id_round_trips_through_state_json() {
        let mut operation = operation();
        operation.roll_back_id = Some("fedcba9876543210fedcba9876543210".to_string());
        let state = State {
            operation: Some(operation),
            ..State::default()
        };

        let json = serde_json::to_string(&state).unwrap();
        let read_back: State = serde_json::from_str(&json).unwrap();
        assert_eq!(read_back.operation, state.operation);
    }
}
