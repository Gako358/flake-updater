use std::path::Path;
use std::time::Duration;

use flake_updater_contracts::conditions::Conditions;

const POWER_SUPPLY_ROOT: &str = "/sys/class/power_supply";
const NM_SERVICE: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const NM_INTERFACE: &str = "org.freedesktop.NetworkManager";
const METERED_TIMEOUT: Duration = Duration::from_secs(2);

pub async fn conditions() -> Conditions {
    let (on_battery, battery_percent) = battery_conditions(Path::new(POWER_SUPPLY_ROOT));
    Conditions {
        on_battery,
        battery_percent,
        metered: metered().await,
    }
}

fn battery_conditions(root: &Path) -> (bool, Option<u8>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return (false, None);
    };

    let mut mains_online = false;
    let mut discharging = false;
    let mut capacities = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();
        match read_trimmed(&path.join("type")).as_deref() {
            Some("Mains") | Some("USB") => {
                if read_trimmed(&path.join("online")).is_some_and(|value| value != "0") {
                    mains_online = true;
                }
            }
            Some("Battery") => {
                if read_trimmed(&path.join("scope")).as_deref() == Some("Device") {
                    continue;
                }
                if read_trimmed(&path.join("status")).as_deref() == Some("Discharging") {
                    discharging = true;
                    if let Some(capacity) = read_trimmed(&path.join("capacity"))
                        .and_then(|text| text.parse::<u32>().ok())
                    {
                        capacities.push(capacity);
                    }
                }
            }
            _ => {}
        }
    }

    if mains_online || !discharging {
        return (false, None);
    }

    let percent = (!capacities.is_empty()).then(|| {
        let mean = capacities.iter().sum::<u32>() as f64 / capacities.len() as f64;
        mean.round() as u8
    });
    (true, percent)
}

fn read_trimmed(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_string())
}

async fn metered() -> bool {
    matches!(
        tokio::time::timeout(METERED_TIMEOUT, read_metered()).await,
        Ok(Ok(1 | 3))
    )
}

async fn read_metered() -> zbus::Result<u32> {
    let connection = zbus::Connection::system().await?;
    let proxy = zbus::Proxy::new(&connection, NM_SERVICE, NM_PATH, NM_INTERFACE).await?;
    proxy.get_property::<u32>("Metered").await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn write(dir: &Path, name: &str, value: &str) {
        std::fs::write(dir.join(name), value).unwrap();
    }

    fn make_supply(root: &Path, name: &str) -> std::path::PathBuf {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn discharging_battery_with_the_charger_offline_gives_the_level() {
        let dir = tempfile::tempdir().unwrap();
        let ac = make_supply(dir.path(), "AC");
        write(&ac, "type", "Mains\n");
        write(&ac, "online", "0\n");
        let bat = make_supply(dir.path(), "BAT0");
        write(&bat, "type", "Battery\n");
        write(&bat, "status", "Discharging\n");
        write(&bat, "capacity", "34\n");

        assert_eq!(battery_conditions(dir.path()), (true, Some(34)));
    }

    #[test]
    fn two_discharging_batteries_give_the_rounded_mean() {
        let dir = tempfile::tempdir().unwrap();
        for (name, capacity) in [("BAT0", "40"), ("BAT1", "61")] {
            let bat = make_supply(dir.path(), name);
            write(&bat, "type", "Battery\n");
            write(&bat, "status", "Discharging\n");
            write(&bat, "capacity", capacity);
        }

        assert_eq!(battery_conditions(dir.path()), (true, Some(51)));
    }

    #[test]
    fn a_charger_online_1_or_2_gives_no_warning() {
        for online in ["1", "2"] {
            let dir = tempfile::tempdir().unwrap();
            let ac = make_supply(dir.path(), "AC");
            write(&ac, "type", "Mains\n");
            write(&ac, "online", online);
            let bat = make_supply(dir.path(), "BAT0");
            write(&bat, "type", "Battery\n");
            write(&bat, "status", "Discharging\n");
            write(&bat, "capacity", "50\n");

            assert_eq!(battery_conditions(dir.path()), (false, None));
        }
    }

    #[test]
    fn a_device_scoped_battery_alone_gives_no_warning() {
        let dir = tempfile::tempdir().unwrap();
        let bat = make_supply(dir.path(), "BAT0");
        write(&bat, "type", "Battery\n");
        write(&bat, "scope", "Device\n");
        write(&bat, "status", "Discharging\n");
        write(&bat, "capacity", "50\n");

        assert_eq!(battery_conditions(dir.path()), (false, None));
    }

    #[test]
    fn an_empty_or_missing_directory_gives_no_warning() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(battery_conditions(dir.path()), (false, None));
        assert_eq!(
            battery_conditions(&dir.path().join("missing")),
            (false, None)
        );
    }

    #[test]
    fn a_battery_without_capacity_gives_on_battery_without_a_level() {
        let dir = tempfile::tempdir().unwrap();
        let bat = make_supply(dir.path(), "BAT0");
        write(&bat, "type", "Battery\n");
        write(&bat, "status", "Discharging\n");

        assert_eq!(battery_conditions(dir.path()), (true, None));
    }

    #[test]
    fn a_symlinked_usb_supply_is_also_a_charger() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real-usb");
        std::fs::create_dir_all(&real).unwrap();
        write(&real, "type", "USB\n");
        write(&real, "online", "1\n");
        symlink(&real, dir.path().join("USB0")).unwrap();
        let bat = make_supply(dir.path(), "BAT0");
        write(&bat, "type", "Battery\n");
        write(&bat, "status", "Discharging\n");
        write(&bat, "capacity", "50\n");

        assert_eq!(battery_conditions(dir.path()), (false, None));
    }
}
