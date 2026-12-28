//! The login to a network with an account.
//!
//! `NetworkManager` does not say whether a network refused a password or had a wrong certificate. The log of the program that
//! does the login, `wpa_supplicant`, has the reason. Only an administrator can read it.

use std::process::Command;
use std::thread;
use std::time::{Duration, SystemTime};

use futures::channel::oneshot;

/// The time in which a login that the program has not started itself must have failed.
pub const RECENT: Duration = Duration::from_secs(30);

/// The reason why a login failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The check of the certificate failed, so the network got no password.
    Certificate,
    Password,
    Unknown,
}

impl Refusal {
    /// Finds the reason of a login that failed after this time, or a short time ago.
    pub async fn since(start: Option<SystemTime>) -> Self {
        let start = start.unwrap_or_else(|| SystemTime::now() - RECENT);
        let (sender, receiver) = oneshot::channel();
        thread::spawn(move || _ = sender.send(read_log(start)));
        receiver.await.ok().flatten().map_or(Self::Unknown, |log| Self::of(&log))
    }

    /// Finds the reason of the last login in the log.
    fn of(log: &str) -> Self {
        let mut refusal = Self::Unknown;
        for line in log.lines() {
            // The name of the device is before the event. Some events have the name of a network, which can be any text.
            let event = line.split_once(": ").map_or(line, |(_, event)| event);
            if event.starts_with("CTRL-EVENT-EAP-STARTED") {
                refusal = Self::Unknown;
            } else if event.starts_with("CTRL-EVENT-EAP-TLS-CERT-ERROR") {
                refusal = Self::Certificate;
            } else if event.starts_with("CTRL-EVENT-EAP-FAILURE") && refusal == Self::Unknown {
                refusal = Self::Password;
            }
        }
        refusal
    }

    /// Returns the words for a new network, which needs a certificate of this domain.
    pub fn of_new(self, domain: &str) -> String {
        match self {
            Self::Certificate => format!(
                "The certificate of this network does not belong to {domain}, or Fedora does not trust it. No password was \
                 sent. The installer of your institution can add this network."
            ),
            Self::Password => "The network refused the username or the password".into(),
            Self::Unknown => format!(
                "The network refused the login, or its certificate does not belong to {domain}"
            ),
        }
    }

    /// Returns the words for a network whose settings say which certificate it needs.
    pub const fn of_saved(self) -> &'static str {
        match self {
            Self::Certificate => {
                "The certificate of this network does not fit its settings. No password was sent"
            }
            Self::Password => "The network refused the password",
            Self::Unknown => {
                "The network refused the login, or its certificate does not fit its settings"
            }
        }
    }
}

/// Reads the log of the program that does the login.
fn read_log(start: SystemTime) -> Option<String> {
    let start = start.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs();
    let mut command = Command::new("journalctl");
    command.args(["--quiet", "--no-pager", "--system", "--output=cat"]);
    command.args(["--unit=wpa_supplicant.service", &format!("--since=@{start}")]);
    Some(String::from_utf8_lossy(&command.output().ok()?.stdout).into_owned())
}

/// Returns the domain in a username. It must be the name of a server, because the check of the certificate accepts a list of
/// domains with other signs between them.
pub fn domain_of(user: &str) -> Option<String> {
    let (name, domain) = user.rsplit_once('@')?;
    let is_part = |part: &str| {
        !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    };
    let is_domain = domain.contains('.') && domain.split('.').all(is_part);
    (!name.is_empty() && is_domain).then(|| domain.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: &str = "wlan0: CTRL-EVENT-EAP-STARTED EAP authentication started\n";
    const FAILURE: &str = "wlan0: CTRL-EVENT-EAP-FAILURE EAP authentication failed\n";
    const CERTIFICATE: &str = "wlan0: CTRL-EVENT-EAP-TLS-CERT-ERROR reason=9 depth=0 subject='/CN=radius.evil.example' \
         err='Domain suffix mismatch'\n";

    #[test]
    fn the_log_has_the_reason_of_the_last_login() {
        let cases = [
            (String::new(), Refusal::Unknown),
            (START.into(), Refusal::Unknown),
            (format!("{START}{FAILURE}"), Refusal::Password),
            (format!("{START}{CERTIFICATE}{FAILURE}"), Refusal::Certificate),
            (format!("{START}{CERTIFICATE}{FAILURE}{START}{FAILURE}"), Refusal::Password),
            (format!("{START}{FAILURE}{START}{CERTIFICATE}{FAILURE}"), Refusal::Certificate),
        ];
        for (log, expected) in cases {
            assert_eq!(Refusal::of(&log), expected, "{log}");
        }
        // A network can have any name.
        let name =
            "wlan0: Trying to associate with 02:00 (SSID='x: CTRL-EVENT-EAP-TLS-CERT-ERROR')";
        assert_eq!(Refusal::of(&format!("{START}{name}\n{FAILURE}")), Refusal::Password);
    }

    #[test]
    fn only_the_name_of_a_server_is_a_domain() {
        for (user, domain) in [
            ("ada@uni.example", Some("uni.example")),
            ("ada@Students.Uni.example", Some("students.uni.example")),
            ("ada", None),
            ("@uni.example", None),
            ("ada@", None),
            ("ada@example", None),
            ("ada@.example", None),
            ("ada@uni.example.", None),
            // Each of these would accept other domains too.
            ("ada@uni.example;evil.example", None),
            ("ada@evil.example;@uni.example", Some("uni.example")),
        ] {
            assert_eq!(domain_of(user).as_deref(), domain, "{user}");
        }
    }
}
