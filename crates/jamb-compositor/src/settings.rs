//! The settings in `~/.config/jamb`, and the shortcuts.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::{env, fs, io};

use jamb_control::Scheme;
use jamb_desk::Direction;
use serde::Deserialize;
use smithay::input::keyboard::{Keysym, ModifiersState, xkb};

#[derive(Debug, Default)]
pub struct Settings {
    pub scheme: Scheme,
    pub scale: f64,
    pub touchpad: Touchpad,
    pub keys: Vec<(Shortcut, Action)>,
}

/// The file `appearance.toml`, which all components share.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct Appearance {
    scheme: Scheme,
}

/// The file `compositor.toml`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct Compositor {
    scale: f64,
    touchpad: Touchpad,
    keys: BTreeMap<String, String>,
}

impl Default for Compositor {
    fn default() -> Self {
        Self { scale: 1.0, touchpad: Touchpad::default(), keys: BTreeMap::new() }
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
    LogOut,
}

/// A key with Super. Shift is the only other modifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shortcut {
    shift: bool,
    key: Keysym,
}

const KEYS: &[(&str, &str)] = &[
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
    ("Super+Shift+Escape", "log out"),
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
        Self { scheme: appearance.scheme, scale, touchpad: compositor.touchpad, keys }
    }

    /// Returns the action of a pressed key.
    pub fn action(&self, modifiers: ModifiersState, key: Keysym) -> Option<&Action> {
        if !modifiers.logo || modifiers.ctrl || modifiers.alt {
            return None;
        }
        let pressed = Shortcut { shift: modifiers.shift, key };
        self.keys.iter().find(|(shortcut, _)| *shortcut == pressed).map(|(_, action)| action)
    }
}

fn folder() -> PathBuf {
    let home = || PathBuf::from(env::var_os("HOME").unwrap_or_default()).join(".config");
    env::var_os("XDG_CONFIG_HOME").map_or_else(home, PathBuf::from).join("jamb")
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
        let rest = text.strip_prefix("Super+")?;
        let (shift, name) = rest.strip_prefix("Shift+").map_or((false, rest), |name| (true, name));
        let key = xkb::keysym_from_name(name, xkb::KEYSYM_CASE_INSENSITIVE);
        (key != Keysym::NoSymbol).then_some(Self { shift, key })
    }
}

impl Action {
    fn parse(text: &str) -> Option<Self> {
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
            ["log", "out"] => Self::LogOut,
            _ => return None,
        })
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
    fn the_user_can_replace_a_shortcut() {
        let (settings, problems) = settings("[keys]\n\"Super+Return\" = \"run foot\"");
        assert!(problems.is_empty(), "{problems:?}");
        let action = settings.action(held(false), Keysym::Return);
        assert_eq!(action, Some(&Action::Run(vec!["foot".into()])));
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
}
