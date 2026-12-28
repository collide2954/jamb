//! The question that takes the place of the rows, before an action that loses something or for a new device.

use futures::channel::mpsc::UnboundedSender;
use jamb_status::bluetooth::Device;
use jamb_status::networks::{Point, Security};

use crate::power;
use crate::row::End;

#[derive(Debug)]
pub struct Question {
    pub about: About,
    /// The keys are on the button that runs the action.
    pub is_on_button: bool,
    /// The user has moved between the buttons with a key.
    pub shows_ring: bool,
}

#[derive(Debug)]
pub enum About {
    /// An action that closes all apps.
    End(End),
    /// The removal of a saved network.
    Network(Box<Point>),
    /// The removal of a paired device.
    Device(Box<Device>),
    /// Two devices show a number, which has to be the same.
    Compare { device: Box<Device>, code: String, answer: UnboundedSender<bool> },
    /// The user has to type a number on the new device.
    Type { device: Box<Device>, code: String },
}

impl Question {
    /// Starts on the button that changes nothing, if the action loses something.
    pub const fn new(about: About) -> Self {
        let is_on_button = matches!(about, About::Compare { .. });
        Self { about, is_on_button, shows_ring: false }
    }

    pub const fn step(&mut self) {
        self.is_on_button = !self.is_on_button;
        self.shows_ring = true;
    }

    pub fn heading(&self) -> String {
        match &self.about {
            About::End(End::LogOut) => "Log out?".into(),
            About::End(End::Restart) => "Restart?".into(),
            About::End(End::PowerOff) => "Power off?".into(),
            About::Network(point) => format!("Remove {}?", point.name),
            About::Device(device) => format!("Remove {}?", device.name),
            About::Compare { device, .. } | About::Type { device, .. } => {
                format!("Pair with {}", device.name)
            }
        }
    }

    /// Returns the result of the action, or nothing if the heading says everything.
    pub fn text(&self, windows: usize) -> String {
        match &self.about {
            About::End(_) => power::consequence(windows),
            About::Network(point) => match point.security {
                Security::Account => {
                    "The next connection needs your account again. Some institutions also need their installer."
                }
                Security::Certificate => {
                    "Only the installer of your institution can add it again."
                }
                Security::Open | Security::Encrypted => {
                    "The computer no longer connects to it by itself."
                }
                _ => "The next connection needs the password again.",
            }
            .into(),
            About::Device(_) => "To use it again, you have to pair it again.".into(),
            About::Compare { .. } => "The device has to show the same number.".into(),
            About::Type { .. } => "Type this number on the device. Then press Enter.".into(),
        }
    }

    pub fn code(&self) -> Option<&str> {
        match &self.about {
            About::Compare { code, .. } | About::Type { code, .. } => Some(code),
            _ => None,
        }
    }

    pub const fn button(&self) -> Option<&'static str> {
        match self.about {
            About::End(End::LogOut) => Some("Log out"),
            About::End(End::Restart) => Some("Restart"),
            About::End(End::PowerOff) => Some("Power off"),
            About::Network(_) | About::Device(_) => Some("Remove"),
            About::Compare { .. } => Some("Pair"),
            About::Type { .. } => None,
        }
    }

    pub const fn is_dangerous(&self) -> bool {
        !matches!(self.about, About::Compare { .. } | About::Type { .. })
    }

    /// Whether the question belongs to the pairing with a device.
    pub fn is_pairing(&self, id: u64) -> bool {
        matches!(&self.about, About::Compare { device, .. } | About::Type { device, .. } if device.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_open_windows_need_a_text() {
        let question = Question::new(About::End(End::LogOut));
        assert_eq!(question.text(0), "");
        assert_eq!(question.text(1), "1 window is open. Unsaved changes are lost.");
        assert_eq!(question.text(3), "3 windows are open. Unsaved changes are lost.");
    }

    #[test]
    fn a_question_starts_on_cancel() {
        let mut question = Question::new(About::End(End::Restart));
        assert!(!question.is_on_button);
        question.step();
        assert!(question.is_on_button && question.shows_ring);
        question.step();
        assert!(!question.is_on_button);
    }
}
