//! The changes that a row makes outside the compositor. They run in a thread, because the programs for them can be slow.

use std::sync::mpsc::Receiver;
use std::time::Duration;

use jamb_status::power::{self, Mode};
use jamb_status::{light, login, reason};

/// The time after the last change until the services have reported it.
const SETTLE: Duration = Duration::from_millis(150);

/// The highest number of letters of a reason.
const LONGEST: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Sound(jamb_sound::Change),
    /// The brightness in percent.
    Brightness(u8),
    Mode(Mode),
    Suspend,
    Restart,
    PowerOff,
}

impl Change {
    /// Returns true if a later change makes this one useless, as while the user moves a handle.
    fn ends_with(self, later: Self) -> bool {
        use jamb_sound::Change::{Default, Mute, Volume};
        match (self, later) {
            (Self::Sound(Volume(id, _)), Self::Sound(Volume(other, _)))
            | (Self::Sound(Mute(id, _)), Self::Sound(Mute(other, _))) => id == other,
            (Self::Sound(Default(_)), Self::Sound(Default(_)))
            | (Self::Brightness(_), Self::Brightness(_))
            | (Self::Mode(_), Self::Mode(_)) => true,
            _ => false,
        }
    }

    fn apply(self) -> Result<(), String> {
        let (result, failed) = match self {
            Self::Sound(change) => {
                let result = change.apply().map_err(|error| error.to_string());
                (result, "The sound did not change")
            }
            Self::Brightness(percent) => (set_brightness(percent), "The brightness did not change"),
            Self::Mode(mode) => {
                (power::set_mode(mode).map_err(|it| reason(&it)), "The power mode did not change")
            }
            Self::Suspend => {
                (login::suspend().map_err(|it| reason(&it)), "The computer did not suspend")
            }
            Self::Restart => {
                (login::restart().map_err(|it| reason(&it)), "The computer did not restart")
            }
            Self::PowerOff => {
                (login::power_off().map_err(|it| reason(&it)), "The computer did not power off")
            }
        };
        result.map_err(|reason| format!("{failed}: {}", first_line(&reason)))
    }
}

/// Returns the first line of a reason, which can be the whole report of a crash.
fn first_line(reason: &str) -> String {
    let line = reason.lines().find(|line| !line.trim().is_empty()).unwrap_or("no reason given");
    line.trim().chars().take(LONGEST).collect()
}

fn set_brightness(percent: u8) -> Result<(), String> {
    let mut light = light::read().ok_or("The screen has no light to change")?;
    light.set(light.at(percent)).map_err(|error| reason(&error))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Report {
    Failed(String),
    /// All changes have ended.
    Settled,
}

/// Runs all changes in their order until the other side ends.
pub fn run(changes: &Receiver<Change>, report: impl Fn(Report)) {
    while let Ok(first) = changes.recv() {
        let mut next = Some(first);
        while let Some(change) = next {
            for change in useful(change, changes.try_iter()) {
                if let Err(message) = change.apply() {
                    report(Report::Failed(message));
                }
            }
            next = changes.recv_timeout(SETTLE).ok();
        }
        report(Report::Settled);
    }
}

fn useful(first: Change, later: impl Iterator<Item = Change>) -> Vec<Change> {
    let mut waiting = vec![first];
    for change in later {
        waiting.retain(|earlier| !earlier.ends_with(change));
        waiting.push(change);
    }
    waiting
}

#[cfg(test)]
mod tests {
    use jamb_sound::Change::{Mute, Volume};

    use super::*;

    #[test]
    fn a_reason_is_one_short_line() {
        assert_eq!(first_line("\n  Not authorized\n  at line 7"), "Not authorized");
        assert_eq!(first_line(" "), "no reason given");
        assert_eq!(first_line(&"é".repeat(900)).chars().count(), LONGEST);
    }

    #[test]
    fn only_the_last_position_of_a_handle_counts() {
        let sound = Change::Sound;
        let later = [
            sound(Volume(7, 20)),
            sound(Volume(8, 50)),
            sound(Mute(7, false)),
            sound(Volume(7, 30)),
            Change::Brightness(10),
            Change::Brightness(20),
        ];
        let expected = [
            sound(Volume(8, 50)),
            sound(Mute(7, false)),
            sound(Volume(7, 30)),
            Change::Brightness(20),
        ];
        assert_eq!(useful(sound(Volume(7, 10)), later.into_iter()), expected);
    }
}
