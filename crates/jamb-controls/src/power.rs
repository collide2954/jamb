//! The rows of the panel for the power, and the question before the end of the session.

use std::time::Duration;

use jamb_control::{Device, Level, Scheme, State};
use jamb_status::battery::Battery;
use jamb_status::light::Light;
use jamb_status::power::{Left, Limit, Mode, Power};
use jamb_widgets::status;

use crate::row::{End, Row, Shape, Target};

#[derive(Debug, Default)]
pub struct Facts {
    pub battery: Option<Battery>,
    pub power: Option<Power>,
    pub light: Option<Light>,
}

pub fn rows(facts: &Facts, state: &State) -> Vec<Row> {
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

    if let Some(power) = power.filter(|power| !power.modes.is_empty()) {
        let heading = Shape::Heading("Power mode").alone();
        let modes = power.modes.iter().map(|mode| mode_row(*mode, power));
        groups.push(std::iter::once(heading).chain(modes).collect());
    }

    let keys = |action: &str| {
        let action = state.actions.iter().find(|other| other.action == action);
        action.map_or_default(|action| action.keys.join(", "))
    };
    let is_dark = state.scheme == Scheme::Dark;
    groups.push(vec![
        Shape::Switch { name: "Dark", keys: keys("scheme"), on: is_dark }.with(Target::Dark),
        Shape::Switch { name: "Keep the screen on", keys: String::new(), on: state.awake }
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

    let mut rows = Vec::new();
    for group in groups.into_iter().filter(|group| !group.is_empty()) {
        if !rows.is_empty() {
            rows.push(Shape::Line.alone());
        }
        rows.extend(group);
    }
    rows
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

/// The question before an action that closes all apps.
#[derive(Debug, PartialEq, Eq)]
pub struct Question {
    pub end: End,
    /// The keys are on the button that runs the action.
    pub is_on_button: bool,
    /// The user has moved between the buttons with a key.
    pub shows_ring: bool,
}

impl Question {
    pub const fn new(end: End) -> Self {
        Self { end, is_on_button: false, shows_ring: false }
    }

    pub const fn step(&mut self) {
        self.is_on_button = !self.is_on_button;
        self.shows_ring = true;
    }

    pub const fn heading(&self) -> &'static str {
        match self.end {
            End::LogOut => "Log out?",
            End::Restart => "Restart the computer?",
            End::PowerOff => "Power off the computer?",
        }
    }

    pub const fn button(&self) -> &'static str {
        match self.end {
            End::LogOut => "Log out",
            End::Restart => "Restart",
            End::PowerOff => "Power off",
        }
    }
}

/// Returns what the end of the session means for the open windows.
pub fn consequence(windows: usize) -> String {
    match windows {
        0 => "No windows are open.".to_owned(),
        1 => "One window is open, and unsaved changes in it are lost.".to_owned(),
        count => format!("{count} windows are open, and unsaved changes in them are lost."),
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
            "Power mode",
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
        assert_eq!(names(&rows(&facts, &state)), expected);
    }

    #[test]
    fn a_computer_without_a_battery_starts_with_the_switches() {
        let names = names(&rows(&Facts::default(), &State::default()));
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

    #[test]
    fn a_question_starts_on_cancel() {
        let mut question = Question::new(End::Restart);
        assert!(!question.is_on_button);
        question.step();
        assert!(question.is_on_button && question.shows_ring);
        question.step();
        assert!(!question.is_on_button);
    }
}
