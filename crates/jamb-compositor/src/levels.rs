//! The volume, the microphone and the brightness of the screen, which the keys for them change.
//!
//! `wpctl` of `WirePlumber` changes the sound, and logind the screen. Both run in threads, because a slow program must
//! not stop the desktop.

use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use jamb_control::{Device, Level};
use jamb_status::light::{self, Light};
use jamb_status::wpctl;
use smithay::input::keyboard::Keycode;
use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::calloop::channel::{self, Sender};
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};

use crate::state::Jamb;

/// The change of one press in percent.
const STEP: u8 = 5;

/// The time in which the components show a level.
const SHOWN: Duration = Duration::from_secs(1);

/// The time until a held key repeats, and the time between two of its changes.
const DELAY: Duration = Duration::from_millis(500);
const RATE: Duration = Duration::from_millis(100);

/// The highest number of changes that wait for a slow program. More of them are lost.
const WAITING: usize = 2;

const SPEAKER: &str = "@DEFAULT_AUDIO_SINK@";
const MICROPHONE: &str = "@DEFAULT_AUDIO_SOURCE@";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Volume(Turn),
    /// Turns the sound off or on.
    Mute,
    /// Turns the microphone off or on.
    MuteMicrophone,
    Brightness(Turn),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    Up,
    Down,
}

#[derive(Debug)]
pub struct Levels {
    sound: SyncSender<Change>,
    screen: SyncSender<Change>,
    /// The level that the components show now.
    pub shown: Option<Level>,
    /// The number of the last level. A timer of an earlier one does nothing.
    number: u64,
    /// The key that repeats its change, and its number.
    held: Option<(Keycode, u64)>,
    presses: u64,
}

impl Levels {
    pub fn new(events: &LoopHandle<'static, Jamb>) -> Result<Self> {
        let (sender, levels) = channel::channel();
        let inserted = events.insert_source(levels, |event, (), jamb| {
            if let channel::Event::Msg(level) = event {
                jamb.show_level(level);
            }
        });
        inserted.map_err(|error| error.error)?;
        // A sound server that hangs does not stop the keys for the screen.
        let (sound, screen) = (start(change_sound, sender.clone()), start(change_screen, sender));
        Ok(Self { sound, screen, shown: None, number: 0, held: None, presses: 0 })
    }
}

/// Runs a function for each change in a thread.
fn start(run: fn(Change) -> Result<Level>, levels: Sender<Level>) -> SyncSender<Change> {
    let (sender, changes): (_, Receiver<Change>) = sync_channel(WAITING);
    thread::spawn(move || {
        for change in changes {
            match run(change) {
                Ok(level) => _ = levels.send(level),
                Err(error) => tracing::warn!("A key for the sound or the screen failed: {error:#}"),
            }
        }
    });
    sender
}

impl Jamb {
    pub fn change_level(&mut self, change: Change) {
        let thread = match change {
            Change::Volume(_) | Change::Mute | Change::MuteMicrophone => &self.levels.sound,
            Change::Brightness(_) => &self.levels.screen,
        };
        let _ = thread.try_send(change);
    }

    /// Repeats the change of a key until its release. Apps repeat their keys themselves, but no app has this one.
    pub fn hold_level_key(&mut self, code: Keycode, change: Change) {
        if matches!(change, Change::Mute | Change::MuteMicrophone) {
            return;
        }
        self.levels.presses += 1;
        let held = Some((code, self.levels.presses));
        self.levels.held = held;
        let timer = self.events.insert_source(Timer::from_duration(DELAY), move |_, (), jamb| {
            if jamb.levels.held != held {
                return TimeoutAction::Drop;
            }
            jamb.change_level(change);
            TimeoutAction::ToDuration(RATE)
        });
        if let Err(error) = timer {
            tracing::error!("Could not start a timer: {error}");
        }
    }

    pub fn release_level_key(&mut self, code: Keycode) {
        self.levels.held.take_if(|(held, _)| *held == code);
    }

    fn show_level(&mut self, level: Level) {
        self.levels.shown = Some(level);
        self.levels.number += 1;
        let number = self.levels.number;
        self.report();
        self.later(SHOWN, move |jamb| {
            if jamb.levels.number == number {
                jamb.levels.shown = None;
                jamb.report();
            }
        });
    }
}

/// Returns the next level in whole steps. A program can set a volume above 100, which only the key for less changes.
fn next(percent: u8, turn: Turn) -> u8 {
    match turn {
        Turn::Up => percent.max((percent / STEP + 1).saturating_mul(STEP).min(100)),
        Turn::Down => percent.saturating_sub(1) / STEP * STEP,
    }
}

fn change_sound(change: Change) -> Result<Level> {
    let (of, target) = match change {
        Change::MuteMicrophone => (Device::Microphone, MICROPHONE),
        _ => (Device::Sound, SPEAKER),
    };
    match change {
        Change::Volume(turn) => {
            let (percent, muted) = volume(target)?;
            if muted && turn == Turn::Up {
                wpctl::run(&["set-mute", target, "0"])?;
            }
            wpctl::run(&["set-volume", target, &format!("{}%", next(percent, turn))])?;
        }
        _ => _ = wpctl::run(&["set-mute", target, "toggle"])?,
    }
    let (percent, muted) = volume(target)?;
    Ok(Level { of, percent, muted })
}

/// Returns the volume in percent, and true if it is off.
fn volume(target: &str) -> Result<(u8, bool)> {
    let text = wpctl::run(&["get-volume", target])?;
    read_volume(&text).with_context(|| format!("The volume of wpctl is `{}`", text.trim()))
}

/// Reads a line such as `Volume: 0.45 [MUTED]`.
fn read_volume(text: &str) -> Option<(u8, bool)> {
    let mut words = text.strip_prefix("Volume:")?.split_whitespace();
    let part: f32 = words.next()?.parse().ok()?;
    Some((light::percent(part), words.next() == Some("[MUTED]")))
}

/// Returns the light after a press. A driver can have fewer steps than the keys, so this takes the first level
/// that changes the light.
fn next_light(light: &Light, turn: Turn) -> u32 {
    let mut percent = light.percent();
    loop {
        let next = next(percent, turn);
        let now = light.at(next);
        let changes = match turn {
            Turn::Up => now > light.now,
            Turn::Down => now < light.now,
        };
        if changes {
            return now;
        }
        if next == percent {
            return light.now;
        }
        percent = next;
    }
}

fn change_screen(change: Change) -> Result<Level> {
    let Change::Brightness(turn) = change else {
        bail!("The change is not for the screen");
    };
    let mut light = light::read().context("No screen has a light to change")?;
    let now = next_light(&light, turn);
    if now != light.now {
        light.set(now).context("logind did not change the brightness")?;
    }
    Ok(Level { of: Device::Screen, percent: light.percent(), muted: false })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_goes_to_the_next_whole_step() {
        for (percent, up, down) in
            [(0, 5, 0), (3, 5, 0), (5, 10, 0), (47, 50, 45), (98, 100, 95), (100, 100, 95)]
        {
            assert_eq!((next(percent, Turn::Up), next(percent, Turn::Down)), (up, down));
        }
    }

    #[test]
    fn the_key_for_more_does_not_lower_a_high_volume() {
        assert_eq!((next(130, Turn::Up), next(130, Turn::Down)), (130, 125));
        assert_eq!((next(255, Turn::Up), next(255, Turn::Down)), (255, 250));
    }

    #[test]
    fn the_volume_comes_from_wpctl() {
        assert_eq!(read_volume("Volume: 0.45\n"), Some((45, false)));
        assert_eq!(read_volume("Volume: 0.29 [MUTED]\n"), Some((29, true)));
        assert_eq!(read_volume("Volume: 1.30\n"), Some((130, false)));
        for text in ["", "Volume:", "Volume: loud", "Could not connect to PipeWire"] {
            assert_eq!(read_volume(text), None, "{text}");
        }
    }

    fn light(now: u32, max: u32) -> Light {
        Light { name: "light".into(), now, max }
    }

    #[test]
    fn each_press_changes_the_light_until_the_end() {
        for max in [1, 2, 7, 15, 100, 255, 1515, 19_200, 96_000, u32::MAX] {
            for start in [0, 1, max / 3, max / 2, max - 1, max] {
                let mut up = light(start, max);
                for _ in 0..21 {
                    let next = next_light(&up, Turn::Up);
                    assert!(next > up.now || (next, up.now) == (max, max), "{up:?}");
                    up.now = next;
                }
                assert_eq!(up.now, max);
                let mut down = up;
                for _ in 0..21 {
                    let next = next_light(&down, Turn::Down);
                    assert!(next < down.now || (next, down.now) == (1, 1), "{down:?}");
                    down.now = next;
                }
                assert_eq!(down.now, 1);
            }
        }
    }

    #[test]
    fn the_steps_are_small_in_the_dark() {
        let half = light(light(0, 1515).at(50), 1515);
        assert_eq!((half.now, half.percent()), (379, 50));
        assert_eq!(next_light(&half, Turn::Down), 307);
        assert_eq!(next_light(&light(4, 1515), Turn::Up), 15);
    }

    #[test]
    fn a_light_that_is_off_stays_off_after_the_key_for_less() {
        assert_eq!(next_light(&light(0, 1515), Turn::Down), 0);
    }
}
