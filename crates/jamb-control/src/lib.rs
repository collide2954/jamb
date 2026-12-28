//! The protocol between the compositor and the other components of Jamb.
//!
//! The compositor listens on a Unix socket. It sends its [`State`] after each change, and a component sends a
//! [`Command`]. Both are JSON objects on one line.

use std::env;
use std::io::{self, BufRead, BufReader, Lines, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The environment variable with the path of the control socket.
pub const SOCKET: &str = "JAMB_SOCKET";

/// The height of the bar in logical pixels.
pub const BAR_HEIGHT: i32 = 26;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scheme {
    #[default]
    Light,
    Dark,
}

/// The app ID of the window in which the user chooses a screen or a window for an app.
pub const SHARE: &str = "jamb-share";

/// The app ID of the dialog in which the user types a password for a program.
pub const PROMPT: &str = "jamb-prompt";

/// The app ID of a card with a notification.
pub const CARD: &str = "jamb-card";

/// The app ID of the card with a level.
pub const LEVEL: &str = "jamb-level";

/// The app ID of the lock screen. The title of its window is the name of the output.
pub const LOCK: &str = "jamb-lock";

/// The line that the lock screen writes to its standard output after the right password.
pub const UNLOCK: &str = "unlock";

/// A panel that opens below its place in the bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Panel {
    /// The month and the notifications.
    Clock,
    /// The Wi-Fi networks, the cables and the tunnels.
    Network,
    /// The Bluetooth devices.
    Bluetooth,
    /// The volumes, and the devices for the sound.
    Sound,
    /// The battery, the screen and the end of the session.
    Power,
}

impl Panel {
    pub const ALL: [Self; 5] =
        [Self::Clock, Self::Network, Self::Bluetooth, Self::Sound, Self::Power];

    /// The name of the panel in the settings and for its program.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Clock => "notifications",
            Self::Network => "network",
            Self::Bluetooth => "bluetooth",
            Self::Sound => "sound",
            Self::Power => "power",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|panel| panel.name() == name)
    }

    /// The app ID of its window. Each panel has another one, because the window of a slow program can arrive after the
    /// user has already opened the next panel.
    pub const fn app_id(self) -> &'static str {
        match self {
            Self::Clock => "jamb-panel-clock",
            Self::Network => "jamb-panel-network",
            Self::Bluetooth => "jamb-panel-bluetooth",
            Self::Sound => "jamb-panel-sound",
            Self::Power => "jamb-panel-power",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenPanel {
    pub panel: Panel,
    /// The name of the output.
    pub output: String,
}

/// The state of the desktop that the components show.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub scheme: Scheme,
    pub outputs: Vec<Output>,
    /// In the order of opening.
    pub windows: Vec<Window>,
    /// The windows by their last use, the most recent one first.
    pub recent: Vec<u64>,
    pub actions: Vec<Action>,
    pub panel: Option<OpenPanel>,
    /// The apps with notifications that the user has not seen in the list.
    pub unread: Vec<Unread>,
    /// The level that a key has changed a moment ago.
    pub level: Option<Level>,
    pub locked: bool,
    pub caps_lock: bool,
    /// The pictures that other programs receive.
    pub sharing: Option<Sharing>,
    /// The user keeps the screen on, so it does not dim or lock without input.
    pub awake: bool,
}

/// The most that any program sees of the desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sharing {
    /// One window or more, without anything above them.
    Windows,
    Screen,
}

/// The volume of the sound or of the microphone, or the brightness of the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Level {
    pub of: Device,
    /// A volume can be above 100.
    pub percent: u8,
    /// The sound or the microphone is off, and the level is the one that comes back.
    pub muted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Device {
    Sound,
    Microphone,
    Screen,
}

/// The number of new notifications of an app.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unread {
    /// The name of the app.
    pub app: String,
    pub count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Output {
    /// The name of the connector, such as `eDP-1`.
    pub name: String,
    pub workspace: u8,
    pub active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    pub id: u64,
    pub workspace: u8,
    pub title: String,
    pub app_id: String,
    pub hidden: bool,
    pub focused: bool,
    /// The name of the window in the protocol `ext-foreign-toplevel-list`, or nothing before its first frame.
    pub handle: String,
}

/// An action of the desktop with its present shortcuts, if it has any.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Action {
    /// The text of the action in the settings, such as `place left`.
    pub action: String,
    pub name: String,
    /// The shortcuts in the words of the interface, such as `Super+Left`.
    pub keys: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum Command {
    /// Shows a workspace on an output.
    Show {
        output: String,
        workspace: u8,
    },
    /// Focuses a window and shows it if it is hidden.
    Focus {
        id: u64,
    },
    Hide {
        id: u64,
    },
    /// Runs an action by its text in the settings.
    Run {
        action: String,
    },
    /// Starts an app by the name of its desktop file, with its program and the arguments. If it does not open, a notification
    /// has the name for the user.
    Start {
        app: String,
        name: String,
        program: Vec<String>,
    },
    /// Opens a panel on an output, or closes it if it is open there.
    Panel {
        panel: Panel,
        output: String,
    },
    /// Reports the apps with notifications that the user has not seen in the list.
    Unread {
        apps: Vec<Unread>,
    },
    /// Ends each share of a screen or a window.
    StopSharing,
    /// Changes the scheme now, and in the settings.
    Scheme {
        scheme: Scheme,
    },
    /// Keeps the screen on until the end of the session, or stops this.
    Awake {
        awake: bool,
    },
    /// Presses or releases a key by its Linux input code. Only the headless compositor accepts it.
    Key {
        code: u32,
        pressed: bool,
    },
    /// Moves the pointer. Only the headless compositor accepts it.
    Pointer {
        x: f64,
        y: f64,
    },
    /// Presses or releases a button by its Linux input code. Only the headless compositor accepts it.
    Button {
        code: u32,
        pressed: bool,
    },
    /// Connects a monitor with this size, or disconnects it without one. Only the headless compositor
    /// accepts it.
    Monitor {
        name: String,
        size: Option<(i32, i32)>,
    },
    /// Closes or opens the lid of the laptop. Only the headless compositor accepts it.
    Lid {
        closed: bool,
    },
    /// Writes the next frame of a monitor as a PNG file, of the first one without a name. Only the headless
    /// compositor accepts it.
    Picture {
        path: PathBuf,
        #[serde(default)]
        output: Option<String>,
    },
}

/// Encodes a message as one line.
pub fn encode(message: &impl Serialize) -> io::Result<Vec<u8>> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    Ok(line)
}

/// Decodes one line.
pub fn decode<'a, T: Deserialize<'a>>(line: &'a str) -> io::Result<T> {
    Ok(serde_json::from_str(line)?)
}

/// The sending half of a connection to the compositor.
#[derive(Debug)]
pub struct Sender(UnixStream);

impl Sender {
    pub fn send(&mut self, command: &Command) -> io::Result<()> {
        self.0.write_all(&encode(command)?)
    }
}

/// The states of the compositor, which end with the connection.
#[derive(Debug)]
pub struct States(Lines<BufReader<UnixStream>>);

impl Iterator for States {
    type Item = io::Result<State>;

    fn next(&mut self) -> Option<Self::Item> {
        Some(self.0.next()?.and_then(|line| decode(&line)))
    }
}

/// Connects to the compositor of this session.
pub fn connect() -> io::Result<(Sender, States)> {
    let path = env::var_os(SOCKET)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{SOCKET} is not set")))?;
    connect_to(Path::new(&path))
}

/// Connects to the compositor with this control socket.
pub fn connect_to(path: &Path) -> io::Result<(Sender, States)> {
    let stream = UnixStream::connect(path)?;
    Ok((Sender(stream.try_clone()?), States(BufReader::new(stream).lines())))
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;

    use proptest::prelude::*;

    use super::*;

    fn state(title: &str) -> State {
        State {
            scheme: Scheme::Dark,
            outputs: vec![Output { name: "eDP-1".into(), workspace: 3, active: true }],
            windows: vec![Window {
                id: 7,
                workspace: 3,
                title: title.into(),
                app_id: "org.example.App".into(),
                hidden: false,
                focused: true,
                handle: "f3a9".into(),
            }],
            recent: vec![7],
            actions: vec![Action {
                action: "close".into(),
                name: "Close the window".into(),
                keys: vec!["Super+Q".into()],
            }],
            panel: Some(OpenPanel { panel: Panel::Clock, output: "eDP-1".into() }),
            unread: vec![Unread { app: "Mail".into(), count: 2 }],
            level: Some(Level { of: Device::Sound, percent: 45, muted: false }),
            locked: false,
            caps_lock: false,
            sharing: Some(Sharing::Screen),
            awake: true,
        }
    }

    #[test]
    fn a_connection_carries_both_directions() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("control");
        let listener = UnixListener::bind(&path).unwrap();
        let (mut sender, mut states) = connect_to(&path).unwrap();
        let (mut server, _) = listener.accept().unwrap();

        server.write_all(&encode(&state("one")).unwrap()).unwrap();
        assert_eq!(states.next().unwrap().unwrap(), state("one"));

        sender.send(&Command::Focus { id: 7 }).unwrap();
        let mut line = String::new();
        BufReader::new(server.try_clone().unwrap()).read_line(&mut line).unwrap();
        assert_eq!(line, "{\"command\":\"focus\",\"id\":7}\n");

        server.shutdown(std::net::Shutdown::Both).unwrap();
        assert!(states.next().is_none());
    }

    #[test]
    fn a_missing_socket_is_an_error() {
        assert!(connect_to(Path::new("/nonexistent/jamb")).is_err());
    }

    #[test]
    fn a_line_without_a_known_command_is_an_error() {
        assert!(decode::<Command>("{\"command\":\"format_disk\"}").is_err());
    }

    #[test]
    fn each_panel_has_a_name_and_an_app_id_of_its_own() {
        for panel in Panel::ALL {
            assert_eq!(Panel::from_name(panel.name()), Some(panel));
            let same = Panel::ALL.iter().filter(|other| other.app_id() == panel.app_id());
            assert_eq!(same.count(), 1, "{panel:?}");
        }
        assert_eq!(Panel::from_name("clock"), None);
    }

    proptest! {
        #[test]
        fn each_title_stays_on_one_line(title in any::<String>()) {
            let line = encode(&state(&title)).unwrap();
            let line = String::from_utf8(line).unwrap();
            prop_assert_eq!(line.find('\n'), Some(line.len() - 1));
            prop_assert_eq!(decode::<State>(&line).unwrap(), state(&title));
        }
    }
}
