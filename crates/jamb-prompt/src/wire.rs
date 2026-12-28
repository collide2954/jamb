//! The messages between the program that always runs and a dialog. Each one is a line with JSON.

use std::fmt;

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
    Fields(Fields),
    Buttons(Buttons),
}

/// A password in a readable form. Reports of an error do not contain it.
#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct Secret(pub String);

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret")
    }
}

/// A question for the password of a drive, or for the passwords of a network.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Fields {
    pub heading: String,
    pub text: String,
    /// The reason why the last answer was wrong.
    pub warning: String,
    pub items: Vec<Field>,
    /// The labels of the boxes. No box is chosen at the start.
    pub choices: Vec<String>,
    pub accept: String,
    pub program: Option<Program>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Field {
    pub label: String,
    /// The text at the start.
    pub value: Secret,
    /// The field hides its text.
    pub is_secret: bool,
    /// The answer can leave it empty.
    pub is_optional: bool,
}

/// A question that one of its buttons answers.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Buttons {
    pub heading: String,
    pub text: String,
    /// The names of the buttons. The last one changes nothing.
    pub names: Vec<String>,
    /// The programs that are the reason for the question.
    pub programs: Vec<Program>,
    /// The first button can lose data, so it is red.
    pub is_dangerous: bool,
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
    /// The texts of the fields, and the state of each box. The dialog stays open until the program has checked them.
    Fields { texts: Vec<Secret>, chosen: Vec<bool> },
    /// The number of the pressed button.
    Button(usize),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_contains_no_password() {
        let answer = Answer::Fields { texts: vec![Secret("tiger".into())], chosen: Vec::new() };
        assert!(!format!("{answer:?}").contains("tiger"));
        assert_eq!(
            serde_json::to_string(&answer).unwrap(),
            r#"{"Fields":{"texts":["tiger"],"chosen":[]}}"#
        );
    }

    #[test]
    fn a_long_text_is_cut() {
        assert_eq!(limited("Größe"), "Größe");
        assert_eq!(limited(&"ö".repeat(LONGEST)), "ö".repeat(LONGEST));
        assert_eq!(limited(&"ö".repeat(LONGEST + 1)), format!("{}…", "ö".repeat(LONGEST)));
    }
}
