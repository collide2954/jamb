//! The rows of the panel for Bluetooth, and the pairing with a new device.

use std::collections::HashSet;
use std::{mem, thread};

use jamb_status::bluetooth::{Bluetooth, Device, Switch};
use jamb_status::pair::{self, Request};
use jamb_widgets::{Skeleton, status};

use crate::question::{About, Question};
use crate::row::{self, Row, Shape, Target};
use crate::{Controls, Message};

/// The changes that have started and not ended.
#[derive(Debug, Default)]
pub struct Work {
    /// The devices that connect, by their numbers.
    devices: Vec<u64>,
    /// The new state of the switch, until the adapter has it.
    switch: Option<bool>,
    pub searches: bool,
    /// The new devices that do not answer any more.
    pub gone: HashSet<u64>,
    /// The new devices that the user has clicked. They stay in their group after the pairing.
    found: HashSet<u64>,
}

/// The result of a change.
#[derive(Clone, Debug)]
pub struct Outcome {
    /// The number of the device, or nothing for all other changes.
    device: Option<u64>,
    name: String,
    error: Option<String>,
}

/// Keeps the devices at the places that they already have in the panel. A new device that does not answer any more stays,
/// because it can come back.
pub fn keep_places(old: Option<&Bluetooth>, new: &mut Bluetooth) -> HashSet<u64> {
    let (Some(old), Some(Switch { is_on: true, .. })) = (old, new.switch) else {
        return HashSet::new();
    };
    let leave = |device: &Device| (!device.is_paired).then(|| device.clone());
    let devices = mem::take(&mut new.devices);
    let (devices, gone) = row::keep_places(&old.devices, devices, |device| device.id, leave);
    new.devices = devices;
    gone
}

pub fn rows(bluetooth: &Bluetooth, work: &Work) -> Vec<Row> {
    let Bluetooth { switch: Some(switch), devices } = bluetooth else {
        return vec![Shape::Nothing("No Bluetooth adapter").alone()];
    };
    let is_on = work.switch.unwrap_or(switch.is_on) && !switch.is_blocked;
    let detail = if switch.is_blocked { "hardware switch is off" } else { "" };
    let shape = Shape::Switch { name: "Bluetooth", detail: detail.into(), on: is_on };
    let mut first = vec![shape.with(Target::Bluetooth)];
    if !is_on || !switch.is_on {
        return first;
    }
    let place = |device: &Device| {
        let is_gone = work.gone.contains(&device.id);
        let detail = match device.battery {
            _ if is_gone => "out of range".into(),
            _ if work.devices.contains(&device.id) => "connecting".into(),
            Some(percent) if device.is_connected => format!("{percent}%"),
            _ => String::new(),
        };
        let icon = status::device(device.kind);
        let chosen = device.is_connected;
        let shape = Shape::Place { icon, name: device.name.clone(), detail, chosen };
        if is_gone { shape.alone() } else { shape.with(Target::Peer(device.id)) }
    };
    let is_old = |device: &&Device| device.is_paired && !work.found.contains(&device.id);
    let (paired, new): (Vec<&Device>, Vec<&Device>) = devices.iter().partition(is_old);
    first.extend(paired.into_iter().map(place));
    let last = if work.searches {
        let mut rows = vec![Shape::Heading("New devices").alone()];
        if new.is_empty() {
            rows.push(Shape::Skeleton(Skeleton::Place).alone());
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
            self.work.found.insert(id);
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
    use jamb_status::bluetooth::Kind;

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
        let found = |work: &Work| targets(&rows(&state, work));
        assert_eq!(found(&Work::default()), [Target::Bluetooth, Target::Peer(2), Target::Search]);
        let work = Work { searches: true, ..Work::default() };
        assert_eq!(found(&work), [Target::Bluetooth, Target::Peer(2), Target::Peer(1)]);
    }

    #[test]
    fn a_blocked_radio_shows_only_the_switch() {
        for (is_on, is_blocked) in [(true, true), (false, false), (false, true)] {
            let state = state(is_on, is_blocked, vec![device(1, true, false)]);
            assert_eq!(targets(&rows(&state, &Work::default())), [Target::Bluetooth]);
        }
        let none = Bluetooth::default();
        assert_eq!(targets(&rows(&none, &Work::default())), []);
    }

    #[test]
    fn only_a_connected_device_shows_its_battery() {
        let state = state(true, false, vec![device(1, true, true), device(2, true, false)]);
        let details = |work: &Work| -> Vec<String> {
            let rows = rows(&state, work);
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

    #[test]
    fn the_switch_shows_the_wish_of_the_user_at_once() {
        for (is_on, wish) in [(true, false), (false, true)] {
            let state = state(is_on, false, vec![device(1, true, false)]);
            let work = Work { switch: Some(wish), ..Work::default() };
            let rows = rows(&state, &work);
            assert_eq!(rows.len(), 1);
            assert!(matches!(rows[0].shape, Shape::Switch { on, .. } if on == wish));
        }
    }

    #[test]
    fn a_new_device_keeps_its_place() {
        let old = state(
            true,
            false,
            vec![device(1, true, false), device(2, false, false), device(3, false, false)],
        );
        let mut work = Work { searches: true, found: HashSet::from([2]), ..Work::default() };
        let places = |state: &Bluetooth, work: &Work| -> Vec<Option<Target>> {
            let rows = rows(state, work).into_iter().skip(1);
            let is_place = |row: &Row| matches!(row.shape, Shape::Place { .. });
            rows.filter(is_place).map(|row| row.target).collect()
        };
        let [one, two, three] = [1, 2, 3].map(|id| Some(Target::Peer(id)));
        assert_eq!(places(&old, &work), [one, two, three]);

        // The second one is paired now, and the third one does not answer.
        let mut new = state(true, false, vec![device(2, true, true), device(1, true, false)]);
        work.gone = keep_places(Some(&old), &mut new);
        assert_eq!(work.gone, HashSet::from([3]));
        assert_eq!(places(&new, &work), [one, two, None]);

        // The user has removed the first one.
        let mut last = state(true, false, vec![device(2, true, true)]);
        work.gone = keep_places(Some(&new), &mut last);
        assert_eq!(places(&last, &work), [two, None]);
    }
}
