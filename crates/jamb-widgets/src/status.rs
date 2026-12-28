//! The icons for the state of the computer, which are the same everywhere.

use jamb_control::{Device, Level};
use jamb_status::battery::Battery;
use jamb_status::bluetooth::{Bluetooth, Kind};
use jamb_status::network::Network;
use lucide_icons::Icon;

pub const fn battery(battery: Battery) -> Icon {
    match battery.percent {
        _ if battery.charging => Icon::BatteryCharging,
        0..10 => Icon::BatteryWarning,
        10..40 => Icon::BatteryLow,
        40..80 => Icon::BatteryMedium,
        _ => Icon::BatteryFull,
    }
}

pub const fn network(network: Network) -> Icon {
    match network {
        Network::Disconnected => Icon::WifiOff,
        Network::Connecting => Icon::WifiSync,
        Network::Wired => Icon::EthernetPort,
        Network::Wireless(percent) => strength(percent),
        Network::Other => Icon::Smartphone,
    }
}

/// The icon for Bluetooth in the bar, if the computer has it.
pub fn bluetooth(bluetooth: &Bluetooth) -> Option<Icon> {
    let switch = bluetooth.switch?;
    Some(match bluetooth.devices.iter().any(|device| device.is_connected) {
        _ if !switch.is_on => Icon::BluetoothOff,
        true => Icon::BluetoothConnected,
        false => Icon::Bluetooth,
    })
}

pub const fn device(kind: Kind) -> Icon {
    match kind {
        Kind::Headphones => Icon::Headphones,
        Kind::Speaker => Icon::Speaker,
        Kind::Keyboard => Icon::Keyboard,
        Kind::Mouse => Icon::Mouse,
        Kind::Gamepad => Icon::Gamepad2,
        Kind::Tablet => Icon::PenTool,
        Kind::Phone => Icon::Smartphone,
        Kind::Computer => Icon::Laptop,
        Kind::Printer => Icon::Printer,
        Kind::Camera => Icon::Camera,
        Kind::Other => Icon::Bluetooth,
    }
}

/// The icon for the signal of a Wi-Fi network in percent.
pub const fn strength(percent: u8) -> Icon {
    match percent {
        0..25 => Icon::WifiZero,
        25..50 => Icon::WifiLow,
        50..75 => Icon::WifiHigh,
        _ => Icon::Wifi,
    }
}

pub const fn level(level: Level) -> Icon {
    match (level.of, level.percent) {
        (Device::Sound, _) if level.muted => Icon::VolumeX,
        (Device::Sound, 0) => Icon::Volume,
        (Device::Sound, 1..50) => Icon::Volume1,
        (Device::Sound, _) => Icon::Volume2,
        (Device::Microphone, _) if level.muted => Icon::MicOff,
        (Device::Microphone, _) => Icon::Mic,
        (Device::Screen, _) => Icon::Sun,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_low_battery_has_another_icon() {
        let icon = |percent, charging| {
            char::from(battery(Battery { percent, charging, discharging: !charging }))
        };
        assert_eq!(icon(5, false), char::from(Icon::BatteryWarning));
        assert_eq!(icon(5, true), char::from(Icon::BatteryCharging));
        assert_eq!(icon(100, false), char::from(Icon::BatteryFull));
        assert_eq!(char::from(network(Network::Wireless(100))), char::from(Icon::Wifi));
    }

    #[test]
    fn the_icon_shows_the_device_and_its_state() {
        for (of, percent, muted, expected) in [
            (Device::Sound, 0, false, Icon::Volume),
            (Device::Sound, 45, false, Icon::Volume1),
            (Device::Sound, 130, false, Icon::Volume2),
            (Device::Sound, 45, true, Icon::VolumeX),
            (Device::Microphone, 45, false, Icon::Mic),
            (Device::Microphone, 45, true, Icon::MicOff),
            (Device::Screen, 5, false, Icon::Sun),
        ] {
            let icon = level(Level { of, percent, muted });
            assert_eq!(char::from(icon), char::from(expected), "{of:?} {percent} {muted}");
        }
    }
}
