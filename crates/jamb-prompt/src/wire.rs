//! The messages between the program that always runs and a dialog. Each one is a line with JSON.

use serde::{Deserialize, Serialize};

use crate::exchange::{Key, Zeros};
use crate::program::Program;

/// The most letters of a message from a program. A longer one could move the buttons off the screen.
const LONGEST: usize = 500;

/// Cuts a message from a program at its end.
pub fn limited(text: &str) -> String {
    match text.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}…", text.get(..end).unwrap_or_default()),
        None => text.to_owned(),
    }
}

/// The question of a new dialog, or the next one for the same dialog.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Question {
    Rights(Rights),
    Keyring(Box<Keyring>),
}

/// The question of polkit for an action.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Rights {
    pub message: String,
    pub program: Option<Program>,
    /// The account that needs a password.
    pub user: String,
    /// The account is not the one of this session.
    pub is_other: bool,
    /// The number of the request, with which the password check answers polkit.
    pub cookie: String,
}

/// A question of the keyring, or of another program that uses the same protocol.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Keyring {
    pub heading: String,
    pub text: String,
    /// The reason why the last answer was wrong.
    pub warning: String,
    pub kind: Kind,
    /// The label of a box, and its state.
    pub choice: Option<(String, bool)>,
    pub accept: String,
    /// Without a name, the question has only one button.
    pub cancel: String,
    pub program: Option<Program>,
    pub key: Key,
    /// The public number of the other side.
    pub exchange: String,
    pub zeros: Zeros,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Kind {
    Password,
    /// A new password, which the user types twice.
    New,
    /// A question without a password.
    Confirm,
}

/// The answer of a dialog. A dialog that ends without one is canceled.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Answer {
    /// The password was right, and polkit knows it.
    Right,
    /// The exchange contains the encrypted password. The dialog stays open until the program has checked it.
    Yes {
        exchange: String,
        chosen: bool,
        /// The strength of the password between 0 and 10.
        strength: i32,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_text_is_cut() {
        assert_eq!(limited("Größe"), "Größe");
        assert_eq!(limited(&"ö".repeat(LONGEST)), "ö".repeat(LONGEST));
        assert_eq!(limited(&"ö".repeat(LONGEST + 1)), format!("{}…", "ö".repeat(LONGEST)));
    }
}
