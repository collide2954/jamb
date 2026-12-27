//! The windows of a component that has one on each output.

use std::collections::BTreeMap;

use iced::window::settings::PlatformSpecific;
use iced::{Size, Task, window};
use jamb_control::State;

#[derive(Debug)]
pub struct Windows {
    app_id: &'static str,
    /// The size until the compositor gives another one.
    size: Size,
    transparent: bool,
    /// Each window and the name of its output.
    outputs: BTreeMap<window::Id, String>,
}

impl Windows {
    pub const fn new(app_id: &'static str, size: Size) -> Self {
        Self { app_id, size, transparent: false, outputs: BTreeMap::new() }
    }

    /// Lets the compositor show what is below the windows.
    #[must_use]
    pub fn transparent(self) -> Self {
        Self { transparent: true, ..self }
    }

    /// Returns the output of a window.
    pub fn output(&self, window: window::Id) -> Option<&str> {
        self.outputs.get(&window).map(String::as_str)
    }

    /// The compositor finds the output by the title of the window.
    pub fn title(&self, window: window::Id) -> String {
        self.output(window).unwrap_or_default().to_owned()
    }

    /// Opens a window on each new output, and closes the windows of the disconnected ones. The result has one item for
    /// each new window.
    pub fn follow(&mut self, state: &State) -> Task<window::Id> {
        let (missing, extra) = difference(state, &self.outputs);
        let mut tasks = Vec::new();
        for output in missing {
            let (id, open) = window::open(window::Settings {
                size: self.size,
                decorations: false,
                transparent: self.transparent,
                exit_on_close_request: false,
                platform_specific: PlatformSpecific {
                    application_id: self.app_id.into(),
                    ..PlatformSpecific::default()
                },
                ..window::Settings::default()
            });
            self.outputs.insert(id, output);
            tasks.push(open);
        }
        for id in extra {
            self.outputs.remove(&id);
            tasks.push(window::close(id));
        }
        Task::batch(tasks)
    }
}

/// Compares the outputs with the windows. Returns the outputs without a window and the windows without an output.
fn difference<Id: Copy>(state: &State, windows: &BTreeMap<Id, String>) -> (Vec<String>, Vec<Id>) {
    let missing = state.outputs.iter().map(|output| &output.name);
    let missing = missing.filter(|name| !windows.values().any(|other| other == *name)).cloned();
    let extra = windows
        .iter()
        .filter(|(_, name)| !state.outputs.iter().any(|output| output.name == **name));
    (missing.collect(), extra.map(|(id, _)| *id).collect())
}

#[cfg(test)]
mod tests {
    use jamb_control::Output;

    use super::*;

    #[test]
    fn each_output_gets_one_window() {
        let output = |name: &str| Output { name: name.into(), workspace: 1, active: false };
        let state = State { outputs: vec![output("eDP-1"), output("DP-1")], ..State::default() };
        let windows = BTreeMap::from([(1, "eDP-1".to_owned()), (2, "HDMI-1".to_owned())]);
        assert_eq!(difference(&state, &windows), (vec!["DP-1".to_owned()], vec![2]));
    }
}
