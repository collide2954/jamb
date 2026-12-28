//! The rows of the panel for the power, and the question before the end of the session.

use std::time::Duration;

use jamb_control::{Device, Level, Scheme, State};
use jamb_status::battery::Battery;
use jamb_status::light::Light;
use jamb_status::power::{Left, Limit, Mode, Power};
use jamb_widgets::status;

use crate::row::{End, Row, Shape, Target};
use crate::skeleton;

#[derive(Debug, Default)]
pub struct Facts {
    pub battery: Option<Battery>,
    pub power: Option<Power>,
    pub light: Option<Light>,
}

/// Returns the rows. Only the power modes need a service, and `kinds` are those of their last rows.
pub fn rows(facts: &Facts, state: &State, kinds: &str) -> Vec<Row> {
    let power = facts.power.as_ref();
    let mut groups: Vec<Vec<Row>> = Vec::new();

    let battery = facts.battery.map(|battery| {
        let detail = power.and_then(|power| power.left).map_or_default(left);
        let name = format!("Battery {}%", battery.percent);
        Shape::Fact { icon: status::battery(battery), name, detail }.alone()
    });
    let light = facts.light.as_ref().map(|light| {
        let level = Level { of: Device::Screen, percent: light.percent(), muted: false };
        Shape::Level { name: None, level }.with(Target::Brightness)
    });
    groups.push(battery.into_iter().chain(light).collect());

    groups.push(power.map_or_else(|| skeleton::rows(kinds), modes));

    let keys = |action: &str| {
        let action = state.actions.iter().find(|other| other.action == action);
        action.map_or_default(|action| action.keys.join(", "))
    };
    let is_dark = state.scheme == Scheme::Dark;
    groups.push(vec![
        Shape::Switch { name: "Dark", detail: keys("scheme"), on: is_dark }.with(Target::Dark),
        Shape::Switch { name: "Keep the screen on", detail: String::new(), on: state.awake }
            .with(Target::Awake),
    ]);
    let action = |name, keys| Shape::Action { name, keys };
    groups.push(vec![
        action("Lock", keys("lock")).with(Target::Lock),
        action("Suspend", String::new()).with(Target::Suspend),
        action("Log out", keys("log out")).with(Target::End(End::LogOut)),
        action("Restart", String::new()).with(Target::End(End::Restart)),
        action("Power off", String::new()).with(Target::End(End::PowerOff)),
    ]);

    Row::groups(groups)
}

pub fn modes(power: &Power) -> Vec<Row> {
    power.modes.iter().map(|mode| mode_row(*mode, power)).collect()
}

fn mode_row(mode: Mode, power: &Power) -> Row {
    let name = match mode {
        Mode::Saver => "Power saver",
        Mode::Balanced => "Balanced",
        Mode::Performance => "Performance",
    };
    let chosen = power.mode == Some(mode);
    let detail = match power.limit.filter(|_| chosen) {
        Some(Limit::Heat) => "limited by heat",
        Some(Limit::Lap) => "limited on your lap",
        None => "",
    };
    Shape::Choice { name: name.to_owned(), detail, chosen }.with(Target::Mode(mode))
}

fn left(left: Left) -> String {
    match left {
        Left::Empty(time) => format!("{} left", duration(time)),
        Left::Full(time) => format!("{} until full", duration(time)),
    }
}

fn duration(time: Duration) -> String {
    let minutes = time.as_secs().div_ceil(60);
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    }
}

/// Returns what the end of the session means for the open windows.
pub fn consequence(windows: usize) -> String {
    match windows {
        0 => String::new(),
        1 => "1 window is open. Unsaved changes are lost.".to_owned(),
        count => format!("{count} windows are open. Unsaved changes are lost."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(rows: &[Row]) -> Vec<String> {
        let name = |row: &Row| match &row.shape {
            Shape::Line => "-".to_owned(),
            Shape::Heading(name) | Shape::Nothing(name) => (*name).to_owned(),
            Shape::Fact { name, detail, .. } => format!("{name}, {detail}"),
            Shape::Level { level, .. } => format!("{}%", level.percent),
            Shape::Choice { name, chosen, .. } => format!("{name} {chosen}"),
            Shape::Switch { name, on, .. } => format!("{name} {on}"),
            Shape::Action { name, keys } => format!("{name} {keys}"),
            other => format!("{other:?}"),
        };
        rows.iter().map(name).collect()
    }

    #[test]
    fn a_laptop_has_all_rows() {
        let left = Some(Left::Empty(Duration::from_secs(11_500)));
        let facts = Facts {
            battery: Some(Battery { percent: 87, charging: false, discharging: true }),
            power: Some(Power {
                left,
                modes: Mode::ALL.to_vec(),
                mode: Some(Mode::Balanced),
                limit: None,
            }),
            light: Some(Light { name: "light".into(), now: 25, max: 100 }),
        };
        let lock = jamb_control::Action {
            action: "lock".into(),
            name: String::new(),
            keys: vec!["Super+Esc".into()],
        };
        let state =
            State { scheme: Scheme::Dark, awake: false, actions: vec![lock], ..State::default() };
        let expected = [
            "Battery 87%, 3 h 12 min left",
            "50%",
            "-",
            "Power saver false",
            "Balanced true",
            "Performance false",
            "-",
            "Dark true",
            "Keep the screen on false",
            "-",
            "Lock Super+Esc",
            "Suspend ",
            "Log out ",
            "Restart ",
            "Power off ",
        ];
        assert_eq!(names(&rows(&facts, &state, "")), expected);

        // The other rows are at their places before the service for the modes answers.
        let facts = Facts { power: None, ..facts };
        let kinds = skeleton::kinds(&rows(&facts, &state, "nnn"));
        assert_eq!(kinds, "pl-nnn-ss-nnnnn");
    }

    #[test]
    fn a_computer_without_a_battery_starts_with_the_switches() {
        let names = names(&rows(&Facts::default(), &State::default(), ""));
        assert_eq!(names.first().map(String::as_str), Some("Dark false"));
        assert_eq!(names.len(), 8);
    }

    #[test]
    fn the_time_is_short() {
        for (seconds, expected) in
            [(20, "1 min"), (3_540, "59 min"), (3_600, "1 h"), (11_500, "3 h 12 min")]
        {
            assert_eq!(duration(Duration::from_secs(seconds)), expected);
        }
    }
}
