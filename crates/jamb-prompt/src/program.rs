//! The program that needs a password.

use std::path::PathBuf;
use std::{fs, str};

use jamb_apps::{App, name_of};
use serde::{Deserialize, Serialize};

/// The longest name that the kernel has for a process.
const LONGEST: usize = 15;

/// The programs that work for all apps. Their own names mean nothing to most people.
const SERVICES: [(&str, &str); 5] = [
    ("oo7-daemon", "Keyring"),
    ("gnome-keyring-daemon", "Keyring"),
    ("gcr-ssh-agent", "SSH keys"),
    ("pinentry-gnome3", "GnuPG"),
    ("jamb-controls", "Jamb"),
];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Program {
    /// The name of the process.
    pub process: String,
    /// The app in which the process runs, which is a terminal for a command.
    pub app_id: Option<String>,
}

impl Program {
    /// Reads the names of a process.
    pub fn of(process: u32) -> Option<Self> {
        let folder = PathBuf::from(format!("/proc/{process}"));
        let name = fs::read_to_string(folder.join("comm")).ok()?;
        let path = fs::read_link(folder.join("exe")).ok();
        let file = path.as_ref().and_then(|path| path.file_name()?.to_str());
        let group = fs::read_to_string(folder.join("cgroup")).unwrap_or_default();
        Some(Self { process: whole_name(name.trim_end(), file), app_id: app_id(&group) })
    }

    /// Returns the name for the user, and the name of the process if it is another one.
    pub fn names(&self, apps: &[App]) -> (String, Option<String>) {
        let service = SERVICES.iter().find(|(process, _)| *process == self.process);
        let name = match (service, &self.app_id) {
            (Some((_, name)), _) => (*name).to_owned(),
            (None, Some(app_id)) => name_of(app_id, apps),
            (None, None) => return (self.process.clone(), None),
        };
        (name, Some(self.process.clone()))
    }
}

/// The kernel cuts a long name, but not the name of the file. A script has the name of its interpreter there.
fn whole_name(name: &str, file: Option<&str>) -> String {
    let is_cut = name.len() == LONGEST;
    file.filter(|file| is_cut && file.starts_with(name)).unwrap_or(name).to_owned()
}

/// Returns the app of a systemd unit with a name such as `app-jamb-org.gnome.Ptyxis@7n1.service`, as the convention of
/// the desktops defines it.
fn app_id(group: &str) -> Option<String> {
    let units = group.lines().flat_map(|line| line.rsplit('/'));
    let names = units.filter_map(|unit| {
        let name = unit.strip_prefix("app-")?;
        let name = if let Some(name) = name.strip_suffix(".service") {
            name.split_once('@').map_or(name, |(name, _)| name)
        } else {
            let name = name.strip_suffix(".scope").or_else(|| name.strip_suffix(".slice"))?;
            name.rsplit_once('-')?.0
        };
        // The desktop comes before the app. A hyphen in the name of the app is escaped.
        let name = name.rsplit_once('-').map_or(name, |(_, name)| name);
        Some(unescape(name)).filter(|name| !name.is_empty())
    });
    // The last group is the closest one to the process.
    names.into_iter().next()
}

/// Reads the letters that systemd writes as `\x2d`.
fn unescape(name: &str) -> String {
    let mut parts = name.split("\\x");
    let mut bytes = parts.next().unwrap_or_default().as_bytes().to_vec();
    for part in parts {
        let code = part.get(..2).and_then(|code| u8::from_str_radix(code, 16).ok());
        match (code, part.get(2..)) {
            (Some(code), Some(rest)) => {
                bytes.push(code);
                bytes.extend(rest.bytes());
            }
            _ => bytes.extend(part.bytes()),
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_comes_from_the_name_of_its_unit() {
        let user = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/";
        let app = |unit: &str| app_id(&format!("{user}{unit}\n"));
        let some = |name: &str| Some(name.to_owned());
        assert_eq!(app("app-jamb-org.gnome.Ptyxis@7n1.service"), some("org.gnome.Ptyxis"));
        assert_eq!(app("app-jamb-claude\\x2ddesktop@7n2.service"), some("claude-desktop"));
        assert_eq!(app("app-flatpak-com.google.Chrome-812.scope"), some("com.google.Chrome"));
        assert_eq!(app("app-org.kde.kate@autostart.service"), some("org.kde.kate"));
        assert_eq!(
            app("app-jamb-org.gnome.Ptyxis@7n1.service/tab.scope"),
            some("org.gnome.Ptyxis")
        );
        assert_eq!(app("oo7-daemon.service"), None);
        assert_eq!(app_id("0::/system.slice/sshd.service\n"), None);
        assert_eq!(app_id(""), None);
    }

    #[test]
    fn a_long_name_is_whole() {
        assert_eq!(
            whole_name("gnome-keyring-d", Some("gnome-keyring-daemon")),
            "gnome-keyring-daemon"
        );
        assert_eq!(whole_name("pinentry-gnome3", Some("pinentry-gnome3")), "pinentry-gnome3");
        assert_eq!(whole_name("a-long-script-n", Some("bash")), "a-long-script-n");
        assert_eq!(whole_name("pip", Some("pip3.14")), "pip");
    }

    #[test]
    fn a_service_has_a_name_for_the_user() {
        let program = |process: &str, app_id: Option<&str>| Program {
            process: process.into(),
            app_id: app_id.map(Into::into),
        };
        let names = |process, app_id| program(process, app_id).names(&[]);
        assert_eq!(names("oo7-daemon", None), ("Keyring".into(), Some("oo7-daemon".into())));
        assert_eq!(names("systemctl", None), ("systemctl".into(), None));
        let terminal = names("systemctl", Some("org.gnome.Ptyxis"));
        assert_eq!(terminal, ("Ptyxis".into(), Some("systemctl".into())));
    }

    #[test]
    fn this_process_has_a_name() {
        let program = Program::of(std::process::id()).unwrap();
        assert!(
            program.process.starts_with("jamb_prompt")
                || program.process.starts_with("jamb-prompt")
        );
        assert_eq!(Program::of(u32::MAX), None);
    }
}
