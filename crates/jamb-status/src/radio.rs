//! The switches that the kernel has for the Bluetooth radios of the computer.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::thread;

use futures::channel::mpsc::{UnboundedReceiver, unbounded};

const PATH: &str = "/dev/rfkill";

/// The folder with one folder for each radio.
const RADIOS: &str = "/sys/class/rfkill";

/// The size of an event in the first version of the interface, which every kernel accepts.
const SIZE: usize = 8;

/// The numbers of the kernel for a kind of radio and for an operation.
const BLUETOOTH: u8 = 2;
const REMOVED: u8 = 1;
const CHANGE_ALL: u8 = 3;

/// The state of all Bluetooth radios together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Radio {
    pub exists: bool,
    /// A switch or a key of the computer has turned a radio off, and no program can turn it on.
    pub is_blocked: bool,
}

/// The radios by their number, each with the state of its hardware switch.
#[derive(Debug, Default)]
struct Radios(HashMap<u32, bool>);

impl Radios {
    fn read(&mut self, event: [u8; SIZE]) -> Radio {
        let [a, b, c, d, kind, operation, _, hard] = event;
        if kind == BLUETOOTH {
            let number = u32::from_ne_bytes([a, b, c, d]);
            if operation == REMOVED {
                self.0.remove(&number);
            } else {
                self.0.insert(number, hard != 0);
            }
        }
        Radio { exists: !self.0.is_empty(), is_blocked: self.0.values().any(|hard| *hard) }
    }
}

/// Returns true for a computer with a Bluetooth radio.
pub(crate) fn exists() -> bool {
    let is_bluetooth = |path: PathBuf| {
        fs::read_to_string(path.join("type")).is_ok_and(|kind| kind.trim() == "bluetooth")
    };
    let radios = fs::read_dir(RADIOS).into_iter().flatten().flatten();
    radios.map(|radio| radio.path()).any(is_bluetooth)
}

/// Reads the state of the radios. The stream ends at once on a computer without them.
pub(crate) fn watch() -> UnboundedReceiver<Radio> {
    let (sender, receiver) = unbounded();
    thread::spawn(move || {
        let Ok(mut file) = File::open(PATH) else {
            return;
        };
        let mut radios = Radios::default();
        let mut event = [0; SIZE];
        // One call returns one event, and the first ones are the present radios.
        while file.read(&mut event).is_ok_and(|size| size == SIZE) {
            if sender.unbounded_send(radios.read(event)).is_err() {
                return;
            }
        }
    });
    receiver
}

/// Turns all Bluetooth radios on or off. The system keeps this over a restart.
pub(crate) fn switch(is_on: bool) -> io::Result<()> {
    let event = [0, 0, 0, 0, BLUETOOTH, CHANGE_ALL, u8::from(!is_on), 0];
    File::options().write(true).open(PATH)?.write_all(&event)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(number: u8, kind: u8, operation: u8, hard: u8) -> [u8; SIZE] {
        let [a, b, c, d] = u32::from(number).to_ne_bytes();
        [a, b, c, d, kind, operation, 1, hard]
    }

    #[test]
    fn a_radio_stays_while_its_adapter_is_gone() {
        let mut radios = Radios::default();
        let radio = Radio { exists: true, is_blocked: false };
        assert_eq!(radios.read(event(0, 1, 0, 1)), Radio::default());
        assert_eq!(radios.read(event(1, BLUETOOTH, 0, 0)), radio);
        assert_eq!(radios.read(event(2, BLUETOOTH, 0, 0)), radio);
        assert_eq!(radios.read(event(2, BLUETOOTH, REMOVED, 0)), radio);
        assert_eq!(radios.read(event(1, BLUETOOTH, 2, 1)), Radio { is_blocked: true, ..radio });
        assert_eq!(radios.read(event(1, BLUETOOTH, REMOVED, 0)), Radio::default());
    }
}
