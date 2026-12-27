use serde::{Deserialize, Serialize};

pub const STATUS_SCHEMA: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Setup,
    #[default]
    Idle,
    Available,
    Blocked,
    Cleaning,
    Preparing,
    Building,
    /// Only ever used in `Status`, never in `State`: a finished build is
    /// `State.ready` while `State.phase` stays `Available`.
    Ready,
    Activating,
    RollingBack,
    Done,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Popup {
    #[default]
    None,
    Held,
    Show,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Relation {
    #[default]
    Unchecked,
    UpToDate,
    Behind,
    Diverged,
    UnknownRevision,
    UnknownCommit,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Commit {
    pub id: String,
    pub subject: String,
    pub author: String,
    pub time: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunningSystem {
    pub toplevel: String,
    pub revision: Option<String>,
    pub dirty: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Blocker {
    NotARepository {
        path: String,
    },
    WrongBranch {
        expected: String,
        current: Option<String>,
    },
    UncommittedChanges {
        count: u32,
        files: Vec<String>,
    },
    UnpushedCommits {
        count: u32,
    },
    MergeRefused {
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SetupChoice {
    pub path: String,
    pub configuration: String,
    pub label: String,
    #[serde(default)]
    pub tooltip: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SetupInput {
    pub label: String,
    pub submit: String,
    pub browse: String,
    #[serde(default)]
    pub submit_tooltip: String,
    #[serde(default)]
    pub browse_tooltip: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Setup {
    pub choices: Vec<SetupChoice>,
    pub input: Option<SetupInput>,
    pub busy: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    pub percent: u8,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureStage {
    Clean,
    Prepare,
    Build,
    Authorize,
    Activate,
    RollBack,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Failure {
    pub stage: FailureStage,
    pub message: String,
    pub log: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Added,
    Removed,
    Changed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackageChange {
    pub name: String,
    pub kind: ChangeKind,
    pub old: Vec<String>,
    pub new: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClosureDiff {
    pub packages: Vec<PackageChange>,
    pub old_size: u64,
    pub new_size: u64,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CleanupResult {
    pub removed: u32,
    pub freed: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CleanupChoice {
    pub keep: u32,
    pub remove: u32,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cleanup {
    pub total: u32,
    pub keep: u32,
    pub label: String,
    pub note: String,
    pub choices: Vec<CleanupChoice>,
    #[serde(default)]
    pub tooltip: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RollBackChoice {
    pub action: Action,
    pub generation: u32,
    pub created: Option<i64>,
    pub revision: Option<String>,
    pub tooltip: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    pub old_revision: Option<String>,
    pub new_revision: String,
    pub commits: Vec<Commit>,
    pub commits_total: u32,
    pub closure: Option<ClosureDiff>,
    pub downloaded_bytes: u64,
    pub failed_units: Vec<String>,
    pub cleanup: Option<CleanupResult>,
}

/// Strings: check setup update test switch later-1h later-4h later-tomorrow cancel retry
/// roll-back restart show hide close clean-<N> update-clean-<N> skip-clean install
/// install-at-boot roll-back-<G>. N is 2 to 99 and G a generation number, without leading zeros.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Action {
    Check,
    Setup,
    Update,
    Test,
    Switch,
    Later1h,
    Later4h,
    LaterTomorrow,
    Cancel,
    Retry,
    RollBack,
    RollBackTo(u32),
    Restart,
    Show,
    Hide,
    Close,
    Clean(u32),
    UpdateClean(u32),
    SkipClean,
    Install,
    InstallAtBoot,
}

impl std::fmt::Display for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Action::Check => f.write_str("check"),
            Action::Setup => f.write_str("setup"),
            Action::Update => f.write_str("update"),
            Action::Test => f.write_str("test"),
            Action::Switch => f.write_str("switch"),
            Action::Later1h => f.write_str("later-1h"),
            Action::Later4h => f.write_str("later-4h"),
            Action::LaterTomorrow => f.write_str("later-tomorrow"),
            Action::Cancel => f.write_str("cancel"),
            Action::Retry => f.write_str("retry"),
            Action::RollBack => f.write_str("roll-back"),
            Action::RollBackTo(generation) => write!(f, "roll-back-{generation}"),
            Action::Restart => f.write_str("restart"),
            Action::Show => f.write_str("show"),
            Action::Hide => f.write_str("hide"),
            Action::Close => f.write_str("close"),
            Action::Clean(keep) => write!(f, "clean-{keep}"),
            Action::UpdateClean(keep) => write!(f, "update-clean-{keep}"),
            Action::SkipClean => f.write_str("skip-clean"),
            Action::Install => f.write_str("install"),
            Action::InstallAtBoot => f.write_str("install-at-boot"),
        }
    }
}

fn parse_number(text: &str) -> Result<u32, String> {
    let digits = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    if !digits || (text.len() > 1 && text.starts_with('0')) {
        return Err(format!("invalid number: {text}"));
    }
    text.parse().map_err(|_| format!("invalid number: {text}"))
}

fn parse_keep(text: &str) -> Result<u32, String> {
    let value = parse_number(text)?;
    if !(2..=99).contains(&value) {
        return Err(format!("keep out of range: {value}"));
    }
    Ok(value)
}

impl std::str::FromStr for Action {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "check" => Ok(Action::Check),
            "setup" => Ok(Action::Setup),
            "update" => Ok(Action::Update),
            "test" => Ok(Action::Test),
            "switch" => Ok(Action::Switch),
            "later-1h" => Ok(Action::Later1h),
            "later-4h" => Ok(Action::Later4h),
            "later-tomorrow" => Ok(Action::LaterTomorrow),
            "cancel" => Ok(Action::Cancel),
            "retry" => Ok(Action::Retry),
            "roll-back" => Ok(Action::RollBack),
            "restart" => Ok(Action::Restart),
            "show" => Ok(Action::Show),
            "hide" => Ok(Action::Hide),
            "close" => Ok(Action::Close),
            "skip-clean" => Ok(Action::SkipClean),
            "install" => Ok(Action::Install),
            "install-at-boot" => Ok(Action::InstallAtBoot),
            _ => {
                if let Some(keep) = value.strip_prefix("update-clean-") {
                    parse_keep(keep).map(Action::UpdateClean)
                } else if let Some(keep) = value.strip_prefix("clean-") {
                    parse_keep(keep).map(Action::Clean)
                } else if let Some(generation) = value.strip_prefix("roll-back-") {
                    parse_number(generation).map(Action::RollBackTo)
                } else {
                    Err(format!("unknown action: {value}"))
                }
            }
        }
    }
}

impl TryFrom<String> for Action {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<Action> for String {
    fn from(action: Action) -> Self {
        action.to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ButtonStyle {
    Primary,
    Normal,
    Destructive,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Button {
    pub action: Action,
    pub label: String,
    pub style: ButtonStyle,
    #[serde(default)]
    pub tooltip: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct View {
    pub title: String,
    pub message: String,
    pub details: Vec<String>,
    pub progress: Option<Progress>,
    pub buttons: Vec<Button>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub schema: u32,
    pub version: String,
    pub phase: Phase,
    pub popup: Popup,
    pub view: View,
    pub relation: Relation,
    pub running: Option<RunningSystem>,
    pub remote_revision: Option<String>,
    pub commits: Vec<Commit>,
    pub commits_total: u32,
    pub blocker: Option<Blocker>,
    pub failure: Option<Failure>,
    pub summary: Option<Summary>,
    pub restart_required: bool,
    pub checking: bool,
    pub awaiting_password: bool,
    pub password_agent: bool,
    pub focus: bool,
    pub last_check: Option<i64>,
    pub last_check_error: Option<String>,
    pub next_check: Option<i64>,
    pub snoozed_until: Option<i64>,
    pub setup: Option<Setup>,
    pub cleanup: Option<Cleanup>,
    pub generations_total: Option<u32>,
    /// Newest first. Empty when `roll-back` has only one system to restore,
    /// or is not offered.
    #[serde(default)]
    pub roll_back_choices: Vec<RollBackChoice>,
    pub last_cleanup: Option<CleanupResult>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_round_trips_through_display_and_from_str() {
        let actions = [
            Action::Check,
            Action::Setup,
            Action::Update,
            Action::Test,
            Action::Switch,
            Action::Later1h,
            Action::Later4h,
            Action::LaterTomorrow,
            Action::Cancel,
            Action::Retry,
            Action::RollBack,
            Action::RollBackTo(41),
            Action::Restart,
            Action::Show,
            Action::Hide,
            Action::Close,
            Action::Clean(5),
            Action::Clean(99),
            Action::UpdateClean(2),
            Action::SkipClean,
            Action::Install,
            Action::InstallAtBoot,
        ];
        for action in actions {
            let text = action.to_string();
            assert_eq!(text.parse::<Action>().unwrap(), action);
        }
    }

    #[test]
    fn action_round_trips_through_json() {
        let action = Action::UpdateClean(5);
        let json = serde_json::to_string(&action).unwrap();
        assert_eq!(json, "\"update-clean-5\"");
        assert_eq!(serde_json::from_str::<Action>(&json).unwrap(), action);
    }

    #[test]
    fn action_rejects_leading_zero_and_out_of_range_keep() {
        assert!("clean-05".parse::<Action>().is_err());
        assert!("clean-1".parse::<Action>().is_err());
        assert!("clean-100".parse::<Action>().is_err());
        assert!("clean-".parse::<Action>().is_err());
        assert!("bogus".parse::<Action>().is_err());
        assert!("roll-back-".parse::<Action>().is_err());
        assert!("roll-back-041".parse::<Action>().is_err());
        assert!("roll-back-+1".parse::<Action>().is_err());
    }

    #[test]
    fn status_json_shape_round_trips() {
        let status = Status {
            schema: STATUS_SCHEMA,
            version: "0.1.0".to_string(),
            phase: Phase::Idle,
            popup: Popup::None,
            view: View {
                title: "Up to date".to_string(),
                message: String::new(),
                details: Vec::new(),
                progress: None,
                buttons: vec![Button {
                    action: Action::Check,
                    label: "Check".to_string(),
                    style: ButtonStyle::Normal,
                    tooltip: String::new(),
                }],
            },
            relation: Relation::UpToDate,
            running: None,
            remote_revision: None,
            commits: Vec::new(),
            commits_total: 0,
            blocker: None,
            failure: None,
            summary: None,
            restart_required: false,
            checking: false,
            awaiting_password: false,
            password_agent: false,
            focus: false,
            last_check: None,
            last_check_error: None,
            next_check: None,
            snoozed_until: None,
            setup: None,
            cleanup: None,
            generations_total: None,
            roll_back_choices: Vec::new(),
            last_cleanup: None,
        };
        let json = serde_json::to_string(&status).unwrap();
        assert!(json.contains("\"schema\":1"));
        assert!(json.contains("\"phase\":\"idle\""));
        assert!(json.contains("\"action\":\"check\""));
        let read_back: Status = serde_json::from_str(&json).unwrap();
        assert_eq!(read_back, status);
    }

    #[test]
    fn blocker_json_shape_uses_the_kind_tag() {
        let blocker = Blocker::WrongBranch {
            expected: "main".to_string(),
            current: Some("feature".to_string()),
        };
        let json = serde_json::to_string(&blocker).unwrap();
        assert_eq!(
            json,
            r#"{"kind":"wrong_branch","expected":"main","current":"feature"}"#
        );
        assert_eq!(serde_json::from_str::<Blocker>(&json).unwrap(), blocker);
    }

    #[test]
    fn a_status_without_the_tooltip_fields_still_deserializes() {
        let json = r#"{
            "schema":1,
            "version":"0.1.0",
            "phase":"idle",
            "popup":"none",
            "view":{
                "title":"Up to date",
                "message":"",
                "details":[],
                "progress":null,
                "buttons":[{"action":"check","label":"Check","style":"normal"}]
            },
            "relation":"up_to_date",
            "running":null,
            "remote_revision":null,
            "commits":[],
            "commits_total":0,
            "blocker":null,
            "failure":null,
            "summary":null,
            "restart_required":false,
            "checking":false,
            "awaiting_password":false,
            "password_agent":false,
            "focus":false,
            "last_check":null,
            "last_check_error":null,
            "next_check":null,
            "snoozed_until":null,
            "setup":{
                "choices":[{"path":"/home/me/nixos","configuration":"","label":"/home/me/nixos"}],
                "input":{"label":"Folder","submit":"Use this folder","browse":"Browse"},
                "busy":false
            },
            "cleanup":{
                "total":5,
                "keep":2,
                "label":"Clean up first",
                "note":"",
                "choices":[]
            },
            "generations_total":null,
            "last_cleanup":null
        }"#;
        let status: Status = serde_json::from_str(json).unwrap();
        assert_eq!(status.view.buttons[0].tooltip, "");
        let setup = status.setup.unwrap();
        assert_eq!(setup.choices[0].tooltip, "");
        let input = setup.input.unwrap();
        assert_eq!(input.submit_tooltip, "");
        assert_eq!(input.browse_tooltip, "");
        assert_eq!(status.cleanup.unwrap().tooltip, "");
    }
}
