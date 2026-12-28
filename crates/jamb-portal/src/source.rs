//! The screens and windows that an app can receive.

use jamb_control::State;
use zbus::{OwnedVariant, Structure, Variant};

/// The name and the version of the data that remember a permission.
const VENDOR: &str = "jamb";
const VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// The name of the output, such as `eDP-1`.
    Screen(String),
    Window(Window),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    /// The name of the window in the protocol, as long as it is open.
    pub handle: String,
    pub app_id: String,
    pub title: String,
}

/// The kinds of sources that an app wants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kinds {
    pub screens: bool,
    pub windows: bool,
}

/// Returns all sources of these kinds. The windows come after the screens, the last used one first.
pub fn all(state: &State, kinds: Kinds) -> Vec<Source> {
    let screens = state.outputs.iter().filter(|_| kinds.screens);
    let screens = screens.map(|output| Source::Screen(output.name.clone()));
    let find = |id: &u64| state.windows.iter().find(|window| window.id == *id);
    let windows = state.recent.iter().filter_map(find);
    let windows = windows.filter(|window| kinds.windows && !window.handle.is_empty());
    let windows = windows.map(|window| {
        Source::Window(Window {
            handle: window.handle.clone(),
            app_id: window.app_id.clone(),
            title: window.title.clone(),
        })
    });
    screens.chain(windows).collect()
}

/// Encodes a source, so that a later request can have it without a question.
pub fn remember(source: &Source) -> (String, u32, OwnedVariant) {
    let parts = match source {
        Source::Screen(name) => ("screen", name.as_str(), "", ""),
        Source::Window(window) => {
            ("window", window.handle.as_str(), window.app_id.as_str(), window.title.as_str())
        }
    };
    let data = Variant::from(Structure::from(parts));
    (VENDOR.to_owned(), VERSION, data.try_into().unwrap_or_else(|_| OwnedVariant::from(0_u8)))
}

/// Finds the source that an app had before. A window has to be the same one, or to have the same app and title. In any
/// other case, the user has to decide again.
pub fn recall(data: &Variant<'_>, sources: &[Source]) -> Option<Source> {
    let [Variant::Str(vendor), Variant::U32(VERSION), Variant::Variant(data)] = fields(data) else {
        return None;
    };
    let [Variant::Str(kind), Variant::Str(name), Variant::Str(app_id), Variant::Str(title)] =
        fields(data)
    else {
        return None;
    };
    if vendor.as_str() != VENDOR {
        return None;
    }
    let is_same = |source: &&Source| match source {
        Source::Screen(screen) => kind.as_str() == "screen" && screen == name.as_str(),
        Source::Window(window) => kind.as_str() == "window" && window.handle == name.as_str(),
    };
    let is_like = |source: &&Source| match source {
        Source::Screen(_) => false,
        Source::Window(window) => {
            kind.as_str() == "window"
                && window.app_id == app_id.as_str()
                && window.title == title.as_str()
        }
    };
    sources.iter().find(is_same).or_else(|| sources.iter().find(is_like)).cloned()
}

fn fields<'a>(data: &'a Variant<'_>) -> &'a [Variant<'a>] {
    match data {
        Variant::Structure(structure) => structure.fields(),
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use jamb_control::Output;

    use super::*;

    fn window(handle: &str, app_id: &str, title: &str) -> Source {
        let (handle, app_id, title) = (handle.into(), app_id.into(), title.into());
        Source::Window(Window { handle, app_id, title })
    }

    fn state() -> State {
        let output = |name: &str| Output { name: name.into(), workspace: 1, active: false };
        let window = |id: u64, title: &str, handle: &str| jamb_control::Window {
            id,
            workspace: 1,
            title: title.into(),
            app_id: "org.example.Editor".into(),
            hidden: false,
            focused: false,
            handle: handle.into(),
        };
        State {
            outputs: vec![output("eDP-1"), output("DP-1")],
            windows: vec![window(1, "one", "a"), window(2, "two", "b"), window(3, "", "")],
            recent: vec![2, 3, 1],
            ..State::default()
        }
    }

    #[test]
    fn the_sources_are_the_screens_and_the_windows_by_their_last_use() {
        let screens = [Source::Screen("eDP-1".into()), Source::Screen("DP-1".into())];
        let editor = "org.example.Editor";
        let windows = [window("b", editor, "two"), window("a", editor, "one")];
        let both = Kinds { screens: true, windows: true };
        assert_eq!(all(&state(), both), [screens.clone(), windows.clone()].concat());
        assert_eq!(all(&state(), Kinds { windows: false, ..both }), screens);
        assert_eq!(all(&state(), Kinds { screens: false, ..both }), windows);
    }

    #[test]
    fn a_source_comes_back_only_if_it_is_the_same() {
        let mail = |handle: &str, title: &str| window(handle, "org.example.Mail", title);
        let screen = |name: &str| Source::Screen(name.into());
        let present = [screen("eDP-1"), mail("a", "Inbox"), mail("b", "Draft")];
        for (before, now) in [
            (screen("eDP-1"), Some(screen("eDP-1"))),
            (screen("DP-1"), None),
            // The same window with another title.
            (mail("b", "Inbox"), Some(mail("b", "Draft"))),
            // The window of an earlier session.
            (mail("z", "Inbox"), Some(mail("a", "Inbox"))),
            (mail("z", "Outbox"), None),
            (window("z", "org.example.Notes", "Inbox"), None),
        ] {
            let data = Variant::from(Structure::from(remember(&before)));
            assert_eq!(recall(&data, &present), now, "{before:?}");
        }
    }

    #[test]
    fn data_of_another_desktop_are_ignored() {
        let present = [Source::Screen("eDP-1".into())];
        let (_, version, data) = remember(&present[0]);
        let other = Variant::from(Structure::from(("GNOME".to_owned(), version, data)));
        assert_eq!(recall(&other, &present), None);
        let (vendor, _, data) = remember(&present[0]);
        let newer = Variant::from(Structure::from((vendor, 2_u32, data)));
        assert_eq!(recall(&newer, &present), None);
        let number = Variant::from(Structure::from((VENDOR.to_owned(), VERSION, Variant::from(7))));
        assert_eq!(recall(&number, &present), None);
        assert_eq!(recall(&Variant::from("eDP-1"), &present), None);
    }
}
