//! The settings in `~/.config/jamb`, and the shortcuts.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{env, fmt, fs, io};

use jamb_control::{Panel, Scheme};
use jamb_desk::Direction;
use serde::Deserialize;
use smithay::input::keyboard::{Keysym, ModifiersState, xkb};

use crate::levels::{Change, Turn};

#[derive(Debug, Default)]
pub struct Settings {
    pub scheme: Scheme,
    /// Windows, panels and the lock screen move or fade.
    pub motion: bool,
    /// The background picture.
    pub picture: Option<PathBuf>,
    pub scale: f64,
    pub touchpad: Touchpad,
    pub idle: Limits,
    pub keys: Vec<(Shortcut, Action)>,
}

/// The file `appearance.toml`, which all components share.
#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Appearance {
    pub scheme: Scheme,
    pub motion: bool,
    pub picture: Option<PathBuf>,
}

impl Default for Appearance {
    fn default() -> Self {
        Self { scheme: Scheme::default(), motion: true, picture: None }
    }
}

/// The file `compositor.toml`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct Compositor {
    scale: f64,
    touchpad: Touchpad,
    idle: Idle,
    keys: BTreeMap<String, String>,
}

impl Default for Compositor {
    fn default() -> Self {
        Self {
            scale: 1.0,
            touchpad: Touchpad::default(),
            idle: Idle::default(),
            keys: BTreeMap::new(),
        }
    }
}

/// The minutes without input until each step. 0 turns a step off.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct Idle {
    dim: f64,
    lock: f64,
    off: f64,
    suspend: f64,
}

impl Default for Idle {
    fn default() -> Self {
        Self { dim: 4.0, lock: 5.0, off: 1.0, suspend: 15.0 }
    }
}

/// The time without input until each step, or nothing for a step that never comes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Limits {
    pub dim: Option<Duration>,
    pub lock: Option<Duration>,
    /// The screens turn off this long after the lock or the last input.
    pub off: Option<Duration>,
    /// Only on the battery.
    pub suspend: Option<Duration>,
}

impl Limits {
    fn new(idle: Idle, problems: &mut Vec<String>) -> Self {
        let mut limit = |name, minutes: f64| {
            let limit = Duration::try_from_secs_f64(minutes * 60.0);
            if limit.is_err() {
                problems.push(format!("compositor.toml: `{name}` is not a number of minutes"));
            }
            limit.ok().filter(|limit| !limit.is_zero())
        };
        Self {
            dim: limit("dim", idle.dim),
            lock: limit("lock", idle.lock),
            off: limit("off", idle.off),
            suspend: limit("suspend", idle.suspend),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Touchpad {
    pub tap: bool,
    pub natural_scroll: bool,
}

impl Default for Touchpad {
    fn default() -> Self {
        Self { tap: true, natural_scroll: true }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Starts a program with its arguments.
    Run(Vec<String>),
    Close,
    Hide,
    Focus(Direction),
    Place(Direction),
    Workspace(u8),
    Send(u8),
    Open(List),
    Panel(Panel),
    Level(Change),
    /// Changes between light and dark.
    Scheme,
    Lock,
    LogOut,
}

/// The lists that the launcher can show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum List {
    /// Windows, apps and actions.
    All,
    Windows,
    Keys,
}

/// A key with Super. Shift is the only other modifier. A key that has only one purpose, such as the one for the
/// volume, needs no Super.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shortcut {
    with_super: bool,
    shift: bool,
    key: Keysym,
}

const KEYS: &[(&str, &str)] = &[
    ("Super+Space", "launcher"),
    ("Super+Tab", "windows"),
    ("Super+/", "keys"),
    ("Super+M", "notifications"),
    ("Super+Return", "run ptyxis --new-window"),
    ("Super+Q", "close"),
    ("Super+N", "hide"),
    ("Super+H", "focus left"),
    ("Super+J", "focus down"),
    ("Super+K", "focus up"),
    ("Super+L", "focus right"),
    ("Super+Left", "place left"),
    ("Super+Down", "place down"),
    ("Super+Up", "place up"),
    ("Super+Right", "place right"),
    ("Super+D", "scheme"),
    ("Super+Escape", "lock"),
    ("Super+Shift+Escape", "log out"),
    ("XF86AudioRaiseVolume", "volume up"),
    ("XF86AudioLowerVolume", "volume down"),
    ("XF86AudioMute", "mute"),
    ("XF86AudioMicMute", "mute microphone"),
    ("XF86MonBrightnessUp", "brightness up"),
    ("XF86MonBrightnessDown", "brightness down"),
];

impl Settings {
    /// Reads the settings of the user. A file with a mistake is left out and reported.
    pub fn load() -> Self {
        let folder = folder();
        let mut problems = Vec::new();
        let appearance: Appearance = read(&folder.join("appearance.toml"), &mut problems);
        let compositor: Compositor = read(&folder.join("compositor.toml"), &mut problems);
        let settings = Self::new(&appearance, compositor, &mut problems);
        for problem in problems {
            tracing::warn!("{problem}");
        }
        settings
    }

    fn new(appearance: &Appearance, compositor: Compositor, problems: &mut Vec<String>) -> Self {
        let mut keys: Vec<(Shortcut, Action)> = Vec::new();
        let numbers = (1..=9).flat_map(|number| {
            [
                (format!("Super+{number}"), format!("workspace {number}")),
                (format!("Super+Shift+{number}"), format!("send {number}")),
            ]
        });
        let defaults = KEYS.iter().map(|(key, action)| ((*key).to_owned(), (*action).to_owned()));
        for (key, action) in defaults.chain(numbers).chain(compositor.keys) {
            match (Shortcut::parse(&key), Action::parse(&action)) {
                (Some(shortcut), Some(action)) => {
                    keys.retain(|(other, _)| *other != shortcut);
                    keys.push((shortcut, action));
                }
                (None, _) => {
                    problems.push(format!("compositor.toml: `{key}` is not a shortcut with Super"));
                }
                (_, None) => problems.push(format!("compositor.toml: `{action}` is not an action")),
            }
        }
        let scale = if (0.5..=4.0).contains(&compositor.scale) {
            compositor.scale
        } else {
            problems.push(format!(
                "The scale {} in compositor.toml is not between 0.5 and 4",
                compositor.scale
            ));
            1.0
        };
        Self {
            scheme: appearance.scheme,
            motion: appearance.motion,
            picture: appearance.picture.as_deref().map(in_home),
            scale,
            touchpad: compositor.touchpad,
            idle: Limits::new(compositor.idle, problems),
            keys,
        }
    }

    /// Returns the action of a pressed key.
    pub fn action(&self, modifiers: ModifiersState, key: Keysym) -> Option<&Action> {
        let find = |pressed: Shortcut| {
            self.keys.iter().find(|(shortcut, _)| *shortcut == pressed).map(|(_, action)| action)
        };
        let with_super = modifiers.logo && !modifiers.ctrl && !modifiers.alt;
        let shortcut = Shortcut { with_super, shift: modifiers.shift, key };
        // The keys for the volume also work while the user holds another key, for example in a game.
        let alone = Shortcut { with_super: false, shift: false, key };
        with_super.then(|| find(shortcut)).flatten().or_else(|| find(alone))
    }

    /// The actions with a shortcut, and the panels. The workspaces are at the end, because they are the longest group.
    pub fn actions(&self) -> Vec<jamb_control::Action> {
        let mut actions: Vec<jamb_control::Action> = Vec::new();
        for (shortcut, action) in &self.keys {
            let (text, keys) = (action.to_string(), shortcut.to_string());
            match actions.iter_mut().find(|known| known.action == text) {
                Some(known) => known.keys.push(keys),
                None => actions.push(jamb_control::Action {
                    action: text,
                    name: action.name(),
                    keys: vec![keys],
                }),
            }
        }
        for panel in Panel::ALL.map(Action::Panel) {
            let text = panel.to_string();
            if !actions.iter().any(|known| known.action == text) {
                actions.push(jamb_control::Action {
                    action: text,
                    name: panel.name(),
                    keys: Vec::new(),
                });
            }
        }
        actions.sort_by_key(|action| match action.action.split_once(' ') {
            Some(("workspace", _)) => 1,
            Some(("send", _)) => 2,
            _ => 0,
        });
        actions
    }
}

fn home() -> PathBuf {
    PathBuf::from(env::var_os("HOME").unwrap_or_default())
}

/// Returns the folder with the settings.
pub fn folder() -> PathBuf {
    let default = || home().join(".config");
    env::var_os("XDG_CONFIG_HOME").map_or_else(default, PathBuf::from).join("jamb")
}

/// Replaces `~` at the start of a path, and starts any other relative path at the home folder.
fn in_home(path: &Path) -> PathBuf {
    home().join(path.strip_prefix("~").unwrap_or(path))
}

fn read<T: Default + for<'a> Deserialize<'a>>(path: &Path, problems: &mut Vec<String>) -> T {
    let result = match fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text).map_err(|error| error.to_string()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return T::default(),
        Err(error) => Err(error.to_string()),
    };
    result.unwrap_or_else(|error| {
        problems.push(format!("{}: {error}", path.display()));
        T::default()
    })
}

impl Shortcut {
    fn parse(text: &str) -> Option<Self> {
        let rest = text.strip_prefix("Super+");
        let with_super = rest.is_some();
        let rest = rest.unwrap_or(text);
        let (shift, name) = match rest.strip_prefix("Shift+") {
            Some(name) if with_super => (true, name),
            _ => (false, rest),
        };
        let mut letters = name.chars();
        let key = match (letters.next(), letters.next()) {
            (Some(letter), None) => Keysym::from_char(letter.to_ascii_lowercase()),
            _ => xkb::keysym_from_name(name, xkb::KEYSYM_CASE_INSENSITIVE),
        };
        let valid = key != Keysym::NoSymbol && (with_super || has_one_purpose(key));
        valid.then_some(Self { with_super, shift, key })
    }
}

/// Returns true for a key of X11 whose name starts with `XF86`. No app needs one of them for text.
fn has_one_purpose(key: Keysym) -> bool {
    key.raw() >> 16 == 0x1008
}

/// Writes the shortcut in the words of the interface, as `Super+Shift+Q`.
impl fmt::Display for Shortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match (self.with_super, self.shift) {
            (true, true) => "Super+Shift+",
            (true, false) => "Super+",
            (false, _) => "",
        })?;
        match self.key {
            Keysym::XF86_AudioRaiseVolume => f.write_str("Volume up"),
            Keysym::XF86_AudioLowerVolume => f.write_str("Volume down"),
            Keysym::XF86_AudioMute => f.write_str("Mute"),
            Keysym::XF86_AudioMicMute => f.write_str("Microphone mute"),
            Keysym::XF86_MonBrightnessUp => f.write_str("Brightness up"),
            Keysym::XF86_MonBrightnessDown => f.write_str("Brightness down"),
            Keysym::Return => f.write_str("Enter"),
            Keysym::Escape => f.write_str("Esc"),
            Keysym::space => f.write_str("Space"),
            key => match key.key_char().filter(|letter| !letter.is_control()) {
                Some(letter) => write!(f, "{}", letter.to_uppercase()),
                None => f.write_str(&xkb::keysym_get_name(key).replace('_', " ")),
            },
        }
    }
}

impl Action {
    /// Returns true if the action also works on the lock screen.
    pub const fn works_locked(&self) -> bool {
        matches!(self, Self::Level(_))
    }

    /// Returns the name of the action in the interface.
    fn name(&self) -> String {
        let name = match self {
            Self::Run(program) => return format!("Run {}", program.join(" ")),
            Self::Workspace(number) => return format!("Show workspace {number}"),
            Self::Send(number) => return format!("Move the window to workspace {number}"),
            Self::Close => "Close the window",
            Self::Hide => "Hide the window",
            Self::Focus(Direction::Left) => "Focus the window at the left",
            Self::Focus(Direction::Right) => "Focus the window at the right",
            Self::Focus(Direction::Up) => "Focus the window above",
            Self::Focus(Direction::Down) => "Focus the window below",
            Self::Place(Direction::Left) => "Place the window at the left",
            Self::Place(Direction::Right) => "Place the window at the right",
            Self::Place(Direction::Up) => "Move the window up or maximize it",
            Self::Place(Direction::Down) => "Move the window down or restore it",
            Self::Open(List::All) => "Open the launcher",
            Self::Open(List::Windows) => "List the windows",
            Self::Open(List::Keys) => "List the keys",
            Self::Panel(Panel::Clock) => "List the notifications",
            Self::Panel(Panel::Network) => "Open the network panel",
            Self::Panel(Panel::Bluetooth) => "Open the Bluetooth panel",
            Self::Panel(Panel::Sound) => "Open the sound panel",
            Self::Panel(Panel::Power) => "Open the power panel",
            Self::Level(Change::Volume(Turn::Up)) => "Raise the volume",
            Self::Level(Change::Volume(Turn::Down)) => "Lower the volume",
            Self::Level(Change::Mute) => "Turn the sound off or on",
            Self::Level(Change::MuteMicrophone) => "Turn the microphone off or on",
            Self::Level(Change::Brightness(Turn::Up)) => "Make the screen brighter",
            Self::Level(Change::Brightness(Turn::Down)) => "Make the screen darker",
            Self::Scheme => "Change between light and dark",
            Self::Lock => "Lock the screen",
            Self::LogOut => "Log out",
        };
        name.to_owned()
    }

    pub fn parse(text: &str) -> Option<Self> {
        let words: Vec<&str> = text.split_whitespace().collect();
        let number = |text: &str| text.parse().ok().filter(|number| (1..=9).contains(number));
        Some(match words.as_slice() {
            ["run", program @ ..] if !program.is_empty() => {
                Self::Run(program.iter().map(|word| (*word).to_owned()).collect())
            }
            ["close"] => Self::Close,
            ["hide"] => Self::Hide,
            ["focus", to] => Self::Focus(direction(to)?),
            ["place", to] => Self::Place(direction(to)?),
            ["workspace", workspace] => Self::Workspace(number(workspace)?),
            ["send", workspace] => Self::Send(number(workspace)?),
            ["launcher"] => Self::Open(List::All),
            ["windows"] => Self::Open(List::Windows),
            ["keys"] => Self::Open(List::Keys),
            ["volume", "up"] => Self::Level(Change::Volume(Turn::Up)),
            ["volume", "down"] => Self::Level(Change::Volume(Turn::Down)),
            ["mute"] => Self::Level(Change::Mute),
            ["mute", "microphone"] => Self::Level(Change::MuteMicrophone),
            ["brightness", "up"] => Self::Level(Change::Brightness(Turn::Up)),
            ["brightness", "down"] => Self::Level(Change::Brightness(Turn::Down)),
            ["scheme"] => Self::Scheme,
            ["lock"] => Self::Lock,
            ["log", "out"] => Self::LogOut,
            [name] => Self::Panel(Panel::from_name(name)?),
            _ => return None,
        })
    }
}

/// Writes the action as the settings do.
impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let direction = |direction: &Direction| match direction {
            Direction::Left => "left",
            Direction::Right => "right",
            Direction::Up => "up",
            Direction::Down => "down",
        };
        match self {
            Self::Run(program) => write!(f, "run {}", program.join(" ")),
            Self::Close => f.write_str("close"),
            Self::Hide => f.write_str("hide"),
            Self::Focus(to) => write!(f, "focus {}", direction(to)),
            Self::Place(to) => write!(f, "place {}", direction(to)),
            Self::Workspace(number) => write!(f, "workspace {number}"),
            Self::Send(number) => write!(f, "send {number}"),
            Self::Open(List::All) => f.write_str("launcher"),
            Self::Open(List::Windows) => f.write_str("windows"),
            Self::Open(List::Keys) => f.write_str("keys"),
            Self::Panel(panel) => f.write_str(panel.name()),
            Self::Level(Change::Volume(Turn::Up)) => f.write_str("volume up"),
            Self::Level(Change::Volume(Turn::Down)) => f.write_str("volume down"),
            Self::Level(Change::Mute) => f.write_str("mute"),
            Self::Level(Change::MuteMicrophone) => f.write_str("mute microphone"),
            Self::Level(Change::Brightness(Turn::Up)) => f.write_str("brightness up"),
            Self::Level(Change::Brightness(Turn::Down)) => f.write_str("brightness down"),
            Self::Scheme => f.write_str("scheme"),
            Self::Lock => f.write_str("lock"),
            Self::LogOut => f.write_str("log out"),
        }
    }
}

fn direction(text: &str) -> Option<Direction> {
    Some(match text {
        "left" => Direction::Left,
        "right" => Direction::Right,
        "up" => Direction::Up,
        "down" => Direction::Down,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(text: &str) -> (Settings, Vec<String>) {
        let mut problems = Vec::new();
        let compositor = toml::from_str(text).unwrap();
        let settings = Settings::new(&Appearance::default(), compositor, &mut problems);
        (settings, problems)
    }

    fn held(shift: bool) -> ModifiersState {
        ModifiersState { logo: true, shift, ..ModifiersState::default() }
    }

    #[test]
    fn the_default_shortcuts_are_valid() {
        let (settings, problems) = settings("");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(settings.keys.len(), KEYS.len() + 18);
        assert_eq!(settings.action(held(false), Keysym::_3), Some(&Action::Workspace(3)));
        assert_eq!(settings.action(held(true), Keysym::_3), Some(&Action::Send(3)));
        assert_eq!(
            settings.action(held(false), Keysym::Left),
            Some(&Action::Place(Direction::Left))
        );
        assert_eq!(settings.action(held(true), Keysym::Escape), Some(&Action::LogOut));
    }

    #[test]
    fn a_key_without_super_belongs_to_the_app() {
        let (settings, _) = settings("");
        assert_eq!(settings.action(ModifiersState::default(), Keysym::Left), None);
        let control = ModifiersState { ctrl: true, ..held(false) };
        assert_eq!(settings.action(control, Keysym::Left), None);
    }

    #[test]
    fn a_key_for_the_volume_works_with_all_other_keys() {
        let (settings, problems) = settings(
            "[keys]\n\"Super+XF86AudioMute\" = \"lock\"\n\"XF86AudioPlay\" = \"run music\"",
        );
        assert_eq!(problems, [""; 0]);
        let up = Some(&Action::Level(Change::Volume(Turn::Up)));
        let shift = ModifiersState { shift: true, ..ModifiersState::default() };
        let control = ModifiersState { ctrl: true, ..held(true) };
        for modifiers in [ModifiersState::default(), shift, held(false), control] {
            assert_eq!(settings.action(modifiers, Keysym::XF86_AudioRaiseVolume), up);
        }
        let mute = |modifiers| settings.action(modifiers, Keysym::XF86_AudioMute);
        assert_eq!(mute(ModifiersState::default()), Some(&Action::Level(Change::Mute)));
        assert_eq!(mute(held(false)), Some(&Action::Lock));
        let play = settings.action(shift, Keysym::XF86_AudioPlay);
        assert!(matches!(play, Some(Action::Run(_))));
    }

    #[test]
    fn a_letter_needs_super() {
        let (_, problems) = settings("[keys]\nQ = \"close\"\nReturn = \"close\"\nF1 = \"mute\"");
        assert_eq!(problems.len(), 3, "{problems:?}");
    }

    #[test]
    fn the_user_can_replace_a_shortcut() {
        let (settings, problems) = settings("[keys]\n\"Super+Return\" = \"run foot\"");
        assert!(problems.is_empty(), "{problems:?}");
        let action = settings.action(held(false), Keysym::Return);
        assert_eq!(action, Some(&Action::Run(vec!["foot".into()])));
    }

    #[test]
    fn each_action_has_a_name_and_its_present_keys() {
        let (settings, _) =
            settings("[keys]\n\"Super+Shift+Q\" = \"close\"\n\"Super+N\" = \"keys\"");
        let actions = settings.actions();
        let keys = |text: &str| {
            let action = actions.iter().find(|action| action.action == text);
            action.map_or_default(|action| action.keys.join(", "))
        };
        assert_eq!(keys("close"), "Super+Q, Super+Shift+Q");
        assert_eq!(keys("keys"), "Super+/, Super+N");
        assert_eq!(keys("hide"), "");
        assert_eq!(keys("run ptyxis --new-window"), "Super+Enter");
        assert_eq!(keys("place left"), "Super+Left");
        assert_eq!(keys("log out"), "Super+Shift+Esc");
        assert_eq!(keys("launcher"), "Super+Space");
        assert_eq!(keys("send 9"), "Super+Shift+9");
        assert_eq!(keys("volume up"), "Volume up");
        assert_eq!(keys("mute microphone"), "Microphone mute");
        assert_eq!(keys("scheme"), "Super+D");
        assert_eq!(keys("notifications"), "Super+M");
        let power = actions.iter().find(|action| action.action == "power").unwrap();
        assert_eq!((power.name.as_str(), power.keys.len()), ("Open the power panel", 0));
        assert_eq!(actions.last().unwrap().name, "Move the window to workspace 9");
    }

    #[test]
    fn the_text_of_an_action_gives_the_same_action() {
        for (_, action) in settings("").0.keys {
            assert_eq!(Action::parse(&action.to_string()), Some(action));
        }
    }

    #[test]
    fn a_mistake_is_reported_and_the_rest_works() {
        let (settings, problems) = settings(
            "scale = 9.0\n[keys]\n\"Super+Return\" = \"dance\"\n\"Alt+X\" = \"close\"\n\"Super+X\" = \"workspace 12\"",
        );
        assert_eq!(problems.len(), 4, "{problems:?}");
        assert!((settings.scale - 1.0).abs() < f64::EPSILON);
        assert!(matches!(settings.action(held(false), Keysym::Return), Some(Action::Run(_))));
    }

    #[test]
    fn a_picture_can_be_in_the_home_folder() {
        assert_eq!(in_home(Path::new("/a/b.png")), Path::new("/a/b.png"));
        assert_eq!(in_home(Path::new("~/b.png")), home().join("b.png"));
        assert_eq!(in_home(Path::new("Pictures/b.png")), home().join("Pictures/b.png"));
    }
}
