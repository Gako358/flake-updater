use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Conditions {
    pub on_battery: bool,
    pub battery_percent: Option<u8>,
    pub metered: bool,
}
