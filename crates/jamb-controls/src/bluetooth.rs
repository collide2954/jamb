//! The rows of the panel for Bluetooth, and the pairing with a new device.

use std::thread;

use jamb_status::bluetooth::{Bluetooth, Device};
use jamb_status::pair::{self, Request};
use jamb_widgets::status;

use crate::question::{About, Question};
use crate::row::{Row, Shape, Target};
use crate::{Controls, Message};

/// The changes that have started and not ended.
#[derive(Debug, Default)]
pub struct Work {
    /// The devices that connect, by their numbers.
    devices: Vec<u64>,
    /// The new state of the switch, until the adapter has it.
    switch: Option<bool>,
    searches: bool,
}

/// The result of a change.
#[derive(Clone, Debug)]
pub struct Outcome {
    /// The number of the device, or nothing for all other changes.
    device: Option<u64>,
    name: String,
    error: Option<String>,
}

pub fn rows(bluetooth: Option<&Bluetooth>, work: &Work) -> Vec<Row> {
    let Some(Bluetooth { switch, devices }) = bluetooth else {
        return vec![Shape::Nothing("Waiting for Bluetooth").alone()];
    };
    let Some(switch) = switch else {
        return vec![Shape::Nothing("No Bluetooth adapter").alone()];
    };
    let keys = match work.switch {
        Some(true) => "turning on",
        Some(false) => "turning off",
        None => "",
    };
    let is_on = switch.is_on && !switch.is_blocked;
    let shape = Shape::Switch { name: "Bluetooth", keys: keys.into(), on: is_on };
    let mut first = vec![shape.with(Target::Bluetooth)];
    if switch.is_blocked {
        first.push(Shape::Nothing("A switch of the computer has turned it off").alone());
    }
    if !is_on {
        return first;
    }
    let place = |device: &Device| {
        let detail = match device.battery {
            _ if work.devices.contains(&device.id) => "connecting".into(),
            Some(percent) if device.is_connected => format!("{percent}%"),
            _ => String::new(),
        };
        let icon = status::device(device.kind);
        let chosen = device.is_connected;
        Shape::Place { icon, name: device.name.clone(), detail, chosen, locked: false }
            .with(Target::Peer(device.id))
    };
    let (paired, new): (Vec<&Device>, Vec<&Device>) = devices.iter().partition(|it| it.is_paired);
    first.extend(paired.into_iter().map(place));
    let last = if work.searches {
        let mut rows = vec![Shape::Heading("New devices").alone()];
        if new.is_empty() {
            rows.push(Shape::Nothing("Searching. The device must be ready to pair.").alone());
        }
        rows.extend(new.into_iter().map(place));
        rows
    } else {
        vec![
            Shape::Action { name: "Search for new devices", keys: String::new() }
                .with(Target::Search),
        ]
    };
    Row::groups([first, last])
}

impl Controls {
    pub fn run_bluetooth(&mut self, target: Target) {
        let Some(Bluetooth { switch: Some(switch), .. }) = &self.bluetooth else {
            return;
        };
        match target {
            // Only the switch of the computer can turn it on.
            Target::Bluetooth if switch.is_blocked => {}
            Target::Bluetooth => {
                let is_on = !switch.is_on;
                self.work = Work { switch: Some(is_on), ..Work::default() };
                self.change_bluetooth(None, "Bluetooth", move || pair::switch(is_on));
            }
            Target::Search => {
                self.work.searches = true;
                self.change_bluetooth(None, "Bluetooth", || Err(pair::search()));
            }
            Target::Peer(id) => {
                if let Some(device) = self.device(id).cloned() {
                    self.connect(device);
                }
            }
            _ => {}
        }
    }

    pub fn device(&self, id: u64) -> Option<&Device> {
        self.bluetooth.as_ref()?.devices.iter().find(|device| device.id == id)
    }

    /// Connects a device, or ends its connection.
    fn connect(&mut self, device: Device) {
        let Device { id, is_paired, is_connected, .. } = device;
        let name = device.name.clone();
        if self.work.devices.contains(&id) {
            self.stop(device);
        } else if is_connected {
            self.change_bluetooth(None, &name, move || pair::disconnect_device(&device));
        } else if is_paired {
            self.work.devices.push(id);
            self.change_bluetooth(Some(id), &name, move || pair::connect_device(&device));
        } else {
            self.work.devices.push(id);
            let reports = self.reports.clone();
            let place = Box::new(device.clone());
            let ask = move |request| {
                let _ = reports.unbounded_send(Message::Pairing(place.clone(), request));
            };
            self.change_bluetooth(Some(id), &name, move || pair::pair(&device, Box::new(ask)));
        }
    }

    /// Stops a connection that has not started completely. Its error is then no news.
    pub fn stop(&mut self, device: Device) {
        self.work.devices.retain(|id| *id != device.id);
        thread::spawn(move || {
            // The device can be faster than the user.
            let _ = if device.is_paired {
                pair::disconnect_device(&device)
            } else {
                pair::cancel(&device)
            };
        });
    }

    /// Runs a change in a thread of its own, because a device can take a minute.
    pub fn change_bluetooth(
        &self,
        device: Option<u64>,
        name: &str,
        change: impl FnOnce() -> Result<(), String> + Send + 'static,
    ) {
        let reports = self.reports.clone();
        let name = name.to_owned();
        thread::spawn(move || {
            let outcome = Outcome { device, name, error: change().err() };
            let _ = reports.unbounded_send(Message::Linked(outcome));
        });
    }

    pub fn end_link(&mut self, outcome: Outcome) {
        let Outcome { device, name, error } = outcome;
        if let Some(id) = device {
            self.question.take_if(|question| question.is_pairing(id));
            let count = self.work.devices.len();
            self.work.devices.retain(|other| *other != id);
            if self.work.devices.len() == count {
                // The user has stopped it.
                return;
            }
        } else if error.is_some() {
            self.work.searches = false;
        }
        if name == "Bluetooth" {
            self.work.switch = None;
        }
        if let Some(error) = error {
            self.error = Some(format!("{name}: {error}"));
        }
    }

    pub fn answer(&mut self, device: Box<Device>, request: Request) {
        if !self.work.devices.contains(&device.id) {
            return;
        }
        let id = device.id;
        let about = match request {
            Request::Compare { code, answer } => About::Compare { device, code, answer },
            Request::Type { code } => About::Type { device, code },
            Request::End => {
                self.question.take_if(|question| question.is_pairing(id));
                return;
            }
        };
        self.question = Some(Question::new(about));
    }
}

#[cfg(test)]
mod tests {
    use jamb_status::bluetooth::{Kind, Switch};

    use super::*;

    fn device(id: u64, is_paired: bool, is_connected: bool) -> Device {
        Device {
            id,
            name: format!("Device {id}"),
            kind: Kind::Mouse,
            battery: Some(80),
            is_paired,
            is_connected,
            path: "/device".try_into().unwrap(),
        }
    }

    fn state(is_on: bool, is_blocked: bool, devices: Vec<Device>) -> Bluetooth {
        Bluetooth { switch: Some(Switch { is_on, is_blocked }), devices }
    }

    fn targets(rows: &[Row]) -> Vec<Target> {
        rows.iter().filter_map(|row| row.target).collect()
    }

    #[test]
    fn new_devices_appear_only_during_a_search() {
        let state = state(true, false, vec![device(1, false, false), device(2, true, true)]);
        let found = |work: &Work| targets(&rows(Some(&state), work));
        assert_eq!(found(&Work::default()), [Target::Bluetooth, Target::Peer(2), Target::Search]);
        let work = Work { searches: true, ..Work::default() };
        assert_eq!(found(&work), [Target::Bluetooth, Target::Peer(2), Target::Peer(1)]);
    }

    #[test]
    fn a_blocked_radio_shows_only_the_switch() {
        for (is_on, is_blocked) in [(true, true), (false, false), (false, true)] {
            let state = state(is_on, is_blocked, vec![device(1, true, false)]);
            assert_eq!(targets(&rows(Some(&state), &Work::default())), [Target::Bluetooth]);
        }
        let none = Bluetooth::default();
        assert_eq!(targets(&rows(Some(&none), &Work::default())), []);
    }

    #[test]
    fn only_a_connected_device_shows_its_battery() {
        let state = state(true, false, vec![device(1, true, true), device(2, true, false)]);
        let details = |work: &Work| -> Vec<String> {
            let rows = rows(Some(&state), work);
            let detail = |row: Row| match row.shape {
                Shape::Place { detail, .. } => Some(detail),
                _ => None,
            };
            rows.into_iter().filter_map(detail).collect()
        };
        assert_eq!(details(&Work::default()), ["80%", ""]);
        let work = Work { devices: vec![2], ..Work::default() };
        assert_eq!(details(&work), ["80%", "connecting"]);
    }
}
