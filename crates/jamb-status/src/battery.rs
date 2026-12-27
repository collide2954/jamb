//! The battery, or all batteries of the computer together.

use std::path::Path;
use std::time::Duration;
use std::{fs, thread};

use futures::channel::mpsc::{UnboundedReceiver, unbounded};

/// The folder in which Linux describes the batteries and the chargers.
const FOLDER: &str = "/sys/class/power_supply";

/// The time between two readings. The kernel does not report each change.
const PAUSE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Battery {
    pub percent: u8,
    pub charging: bool,
    /// The computer runs on the battery.
    pub discharging: bool,
}

/// Returns the present state, or nothing on a computer without a battery.
pub fn read() -> Option<Battery> {
    read_from(Path::new(FOLDER))
}

pub fn watch() -> UnboundedReceiver<Option<Battery>> {
    let (sender, receiver) = unbounded();
    thread::spawn(move || {
        let mut last = None;
        loop {
            let present = read();
            if last != Some(present) && sender.unbounded_send(present).is_err() {
                return;
            }
            if present.is_none() || sender.is_closed() {
                return;
            }
            last = Some(present);
            thread::sleep(PAUSE);
        }
    });
    receiver
}

fn read_from(folder: &Path) -> Option<Battery> {
    let (mut now, mut full, mut states) = (0, 0, Vec::new());
    for supply in fs::read_dir(folder).ok()?.flatten() {
        let text = |name: &str| {
            fs::read_to_string(supply.path().join(name)).ok().map(|text| text.trim().to_owned())
        };
        // A mouse or a keyboard with a battery has the scope `Device`.
        if text("type").as_deref() != Some("Battery") || text("scope").as_deref() == Some("Device")
        {
            continue;
        }
        let number = |name: &str| text(name)?.parse::<u64>().ok();
        let level = [("energy_now", "energy_full"), ("charge_now", "charge_full")]
            .into_iter()
            .find_map(|(now, full)| Some((number(now)?, number(full)?)))
            .or_else(|| Some((number("capacity")?, 100)));
        if let Some((part, whole)) = level {
            now += part;
            full += whole;
            states.extend(text("status"));
        }
    }
    let percent = (now * 100 + full / 2).checked_div(full)?.min(100);
    let has = |state: &str| states.iter().any(|other| other == state);
    Some(Battery {
        percent: u8::try_from(percent).unwrap_or(100),
        charging: has("Charging"),
        discharging: has("Discharging"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn supplies(supplies: &[(&str, &[(&str, &str)])]) -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        for (name, files) in supplies {
            let path = folder.path().join(name);
            fs::create_dir(&path).unwrap();
            for (file, text) in *files {
                fs::write(path.join(file), format!("{text}\n")).unwrap();
            }
        }
        folder
    }

    #[test]
    fn two_batteries_count_as_one() {
        let first = [
            ("type", "Battery"),
            ("status", "Discharging"),
            ("energy_now", "10000000"),
            ("energy_full", "20000000"),
        ];
        let second = [
            ("type", "Battery"),
            ("status", "Unknown"),
            ("energy_now", "60000000"),
            ("energy_full", "60000000"),
        ];
        let folder = supplies(&[
            ("AC", &[("type", "Mains"), ("online", "0")]),
            ("BAT0", &first),
            ("BAT1", &second),
        ]);
        let expected = Battery { percent: 88, charging: false, discharging: true };
        assert_eq!(read_from(folder.path()), Some(expected));
    }

    #[test]
    fn a_mouse_is_not_the_battery_of_the_computer() {
        let mouse = [
            ("type", "Battery"),
            ("scope", "Device"),
            ("capacity", "40"),
            ("status", "Discharging"),
        ];
        let folder = supplies(&[("hidpp_battery_0", &mouse)]);
        assert_eq!(read_from(folder.path()), None);
        assert_eq!(read_from(Path::new("/nonexistent")), None);
    }

    #[test]
    fn a_battery_can_report_only_its_capacity() {
        let battery = [("type", "Battery"), ("status", "Charging"), ("capacity", "7")];
        let folder = supplies(&[("BAT0", &battery)]);
        let expected = Battery { percent: 7, charging: true, discharging: false };
        assert_eq!(read_from(folder.path()), Some(expected));
    }

    #[test]
    fn a_worn_battery_is_never_above_100() {
        let battery = [
            ("type", "Battery"),
            ("status", "Full"),
            ("charge_now", "5100"),
            ("charge_full", "5000"),
        ];
        let folder = supplies(&[("BAT0", &battery)]);
        assert_eq!(read_from(folder.path()).unwrap().percent, 100);
        // A battery that has just come back can be without a size.
        let empty = [("type", "Battery"), ("energy_now", "0"), ("energy_full", "0")];
        let folder = supplies(&[("BAT0", &empty)]);
        assert_eq!(read_from(folder.path()), None);
    }
}
