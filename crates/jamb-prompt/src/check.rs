//! The password check for polkit. Its helper runs as root and talks with PAM. It also reports the result to polkit, so this
//! program cannot claim that a password was right.

use std::io::{self, BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::Command;
use std::thread;

/// systemd starts the helper for a connection to this socket.
const SOCKET: &str = "/run/polkit/agent-helper.socket";

/// The same helper for a system without the socket. It has the rights of root from its file.
const HELPER: &str = "/usr/lib/polkit-1/polkit-agent-helper-1";

/// A line of the helper.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Said {
    /// PAM waits for an answer, which is a password or a readable text.
    Asks { text: String, is_secret: bool },
    /// PAM has a message, for example about the fingerprint reader.
    Tells(String),
    /// The check has ended.
    Ends { right: bool },
}

impl Said {
    fn read(line: &str) -> Option<Self> {
        let (name, text) = line.split_once(' ').unwrap_or((line, ""));
        let text = || unescape(text).trim().to_owned();
        Some(match name {
            "PAM_PROMPT_ECHO_OFF" => Self::Asks { text: text(), is_secret: true },
            "PAM_PROMPT_ECHO_ON" => Self::Asks { text: text(), is_secret: false },
            "PAM_ERROR_MSG" | "PAM_TEXT_INFO" => Self::Tells(text()),
            "SUCCESS" => Self::Ends { right: true },
            "FAILURE" => Self::Ends { right: false },
            _ => return None,
        })
    }
}

/// Reads a message in which `GLib` has escaped all bytes that are not a readable letter.
fn unescape(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&first, others)) = rest.split_first() {
        rest = others;
        if first != b'\\' {
            bytes.push(first);
            continue;
        }
        let digits = rest.iter().take(3).take_while(|byte| matches!(byte, b'0'..=b'7')).count();
        if let (1.., Some((code, others))) = (digits, rest.split_at_checked(digits)) {
            let code = code.iter().fold(0_u32, |code, digit| code * 8 + u32::from(digit - b'0'));
            bytes.push(u8::try_from(code).unwrap_or(b'?'));
            rest = others;
        } else if let Some((&letter, others)) = rest.split_first() {
            bytes.push(match letter {
                b'n' => b'\n',
                b't' => b'\t',
                b'r' => b'\r',
                b'b' => 0x08,
                b'f' => 0x0c,
                b'v' => 0x0b,
                other => other,
            });
            rest = others;
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The connection to a helper, which ends together with this value.
#[derive(Debug)]
pub struct Helper(UnixStream);

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.0.shutdown(Shutdown::Both);
    }
}

impl Helper {
    /// Starts a check, and sends each line of the helper to a function.
    pub fn start(
        user: &str,
        cookie: &str,
        send: impl Fn(Said) + Send + 'static,
    ) -> io::Result<Self> {
        let stream = match UnixStream::connect(SOCKET) {
            Ok(mut stream) => {
                stream.write_all(format!("{user}\n{cookie}\n").as_bytes())?;
                stream
            }
            Err(_) => run(user, cookie)?,
        };
        Self::follow(stream, send)
    }

    fn follow(stream: UnixStream, send: impl Fn(Said) + Send + 'static) -> io::Result<Self> {
        let reader = BufReader::new(stream.try_clone()?);
        thread::spawn(move || {
            for line in reader.lines().map_while(Result::ok) {
                match Said::read(&line) {
                    Some(end @ Said::Ends { .. }) => return send(end),
                    Some(said) => send(said),
                    None => eprintln!("The helper of polkit sent an unknown line"),
                }
            }
            send(Said::Ends { right: false });
        });
        Ok(Self(stream))
    }

    /// Sends an answer to PAM.
    pub fn answer(&mut self, text: &str) {
        // Without the helper, the end of the check follows.
        let _ = self.0.write_all(format!("{text}\n").as_bytes());
    }
}

fn run(user: &str, cookie: &str) -> io::Result<UnixStream> {
    let (mut ours, theirs) = UnixStream::pair()?;
    let output = OwnedFd::from(theirs.try_clone()?);
    let mut helper =
        Command::new(HELPER).arg(user).stdin(OwnedFd::from(theirs)).stdout(output).spawn()?;
    thread::spawn(move || helper.wait());
    ours.write_all(format!("{cookie}\n").as_bytes())?;
    Ok(ours)
}

/// The state of a check. PAM can want the password later than the user types it.
#[derive(Debug, Default)]
pub struct Check {
    /// The text and the kind of the open question of PAM.
    asks: Option<(String, bool)>,
    /// A typed password that waits for the question.
    held: Option<String>,
    /// PAM has an answer of the user.
    has_answer: bool,
    /// The last message of PAM.
    message: Option<String>,
}

/// The next step after a message or an answer.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Wait,
    Send(String),
    Right,
    /// The password was wrong, for example because the account is locked. A new check can start.
    Wrong(Option<String>),
    /// The check has ended without a question.
    Failed(Option<String>),
}

impl Check {
    /// Returns the message of PAM before the answer.
    pub fn message(&self) -> Option<&str> {
        self.message.as_deref().filter(|_| !self.has_answer)
    }

    /// Returns the question of PAM, and true if the answer is a secret.
    pub fn question(&self) -> Option<(&str, bool)> {
        self.asks.as_ref().map(|(text, is_secret)| (text.as_str(), *is_secret))
    }

    pub fn hear(&mut self, said: Said) -> Step {
        match said {
            Said::Asks { text, is_secret } => {
                if let Some(answer) = self.held.take() {
                    return self.send(answer);
                }
                self.asks = Some((text, is_secret));
                // A second question belongs to the same check.
                self.has_answer = false;
                Step::Wait
            }
            Said::Tells(message) => {
                self.message = Some(message).filter(|message| !message.is_empty());
                Step::Wait
            }
            Said::Ends { right: true } => Step::Right,
            Said::Ends { right: false } if self.has_answer => Step::Wrong(self.message.take()),
            Said::Ends { right: false } => Step::Failed(self.message.take()),
        }
    }

    pub fn submit(&mut self, answer: String) -> Step {
        if self.asks.take().is_some() {
            return self.send(answer);
        }
        self.held = Some(answer);
        Step::Wait
    }

    fn send(&mut self, answer: String) -> Step {
        self.asks = None;
        self.has_answer = true;
        self.message = None;
        Step::Send(answer)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::sync::mpsc::channel;

    use super::*;

    fn asks() -> Said {
        Said::Asks { text: "Password:".into(), is_secret: true }
    }

    fn tells(text: &str) -> Said {
        Said::Tells(text.into())
    }

    const WRONG: Said = Said::Ends { right: false };

    #[test]
    fn the_lines_of_the_helper_are_readable() {
        assert_eq!(Said::read("PAM_PROMPT_ECHO_OFF Password: "), Some(asks()));
        let text = Said::Asks { text: "Code:".into(), is_secret: false };
        assert_eq!(Said::read("PAM_PROMPT_ECHO_ON Code: "), Some(text));
        assert_eq!(
            Said::read(r"PAM_TEXT_INFO Fingerabdruck pr\303\274fen\n\"),
            Some(tells("Fingerabdruck prüfen"))
        );
        assert_eq!(
            Said::read(r#"PAM_ERROR_MSG a \"b\" \\ c\011d"#),
            Some(tells("a \"b\" \\ c\td"))
        );
        assert_eq!(Said::read("SUCCESS"), Some(Said::Ends { right: true }));
        assert_eq!(Said::read("FAILURE"), Some(WRONG));
        assert_eq!(Said::read("polkit"), None);
    }

    #[test]
    fn a_password_goes_to_the_question() {
        let mut check = Check::default();
        assert_eq!(check.hear(asks()), Step::Wait);
        assert_eq!(check.question(), Some(("Password:", true)));
        assert_eq!(check.submit("one".into()), Step::Send("one".into()));
        assert_eq!(check.question(), None);
        assert_eq!(check.hear(Said::Ends { right: true }), Step::Right);
    }

    #[test]
    fn a_password_waits_for_the_fingerprint_reader() {
        let mut check = Check::default();
        check.hear(tells("Place your finger on the reader"));
        assert_eq!(check.message(), Some("Place your finger on the reader"));
        assert_eq!(check.submit("one".into()), Step::Wait);
        assert_eq!(check.hear(tells("No match")), Step::Wait);
        assert_eq!(check.hear(asks()), Step::Send("one".into()));
        assert_eq!(check.message(), None);
        assert_eq!(check.hear(WRONG), Step::Wrong(None));
    }

    #[test]
    fn a_wrong_password_can_have_a_reason() {
        let mut check = Check::default();
        check.hear(asks());
        check.submit("one".into());
        check.hear(tells("The account is locked"));
        assert_eq!(check.hear(WRONG), Step::Wrong(Some("The account is locked".into())));
    }

    #[test]
    fn a_check_can_fail_without_a_question() {
        let mut check = Check::default();
        assert_eq!(check.submit("one".into()), Step::Wait);
        check.hear(tells("The account has expired"));
        assert_eq!(check.hear(WRONG), Step::Failed(Some("The account has expired".into())));
    }

    #[test]
    fn the_helper_hears_the_answers() {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        let (sender, lines) = channel();
        let mut helper = Helper::follow(ours, move |said| _ = sender.send(said)).unwrap();
        theirs.write_all(b"PAM_PROMPT_ECHO_OFF Password: \n").unwrap();
        assert_eq!(lines.recv(), Ok(asks()));
        helper.answer("correct horse");
        let mut answer = [0; 14];
        theirs.read_exact(&mut answer).unwrap();
        assert_eq!(&answer, b"correct horse\n");
        // The end of the dialog also ends the check.
        drop(helper);
        assert_eq!(theirs.read(&mut answer).unwrap(), 0);
        assert_eq!(lines.recv(), Ok(WRONG));
    }
}
