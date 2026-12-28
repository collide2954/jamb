//! The content of the bar, without any widgets.

use jamb_control::{Panel, State, Window};
use jamb_widgets::clock;
use jiff::civil::DateTime;

/// Returns a time as in `Sun, Dec 27 14:32`.
pub fn time(time: DateTime) -> String {
    clock::text(time, "%a, %b %-d %H:%M")
}

/// Returns true if an app has a new notification.
pub fn has_news(state: &State) -> bool {
    state.unread.iter().any(|app| app.count > 0)
}

/// Returns true if a panel is open on this output.
pub fn shows_panel(state: &State, panel: Panel, output: &str) -> bool {
    state.panel.as_ref().is_some_and(|open| open.panel == panel && open.output == output)
}

/// The widest name of a window in logical pixels.
pub const WIDEST: f32 = 220.0;

/// Returns the workspaces that a bar shows: those with windows, and those on a screen.
pub fn workspaces(state: &State) -> Vec<u8> {
    let with_windows = state.windows.iter().map(|window| window.workspace);
    let on_screens = state.outputs.iter().map(|output| output.workspace);
    let mut workspaces: Vec<u8> = with_windows.chain(on_screens).collect();
    workspaces.sort_unstable();
    workspaces.dedup();
    workspaces
}

/// Returns the workspace that an output shows.
pub fn shown(state: &State, output: &str) -> Option<u8> {
    state.outputs.iter().find(|other| other.name == output).map(|output| output.workspace)
}

/// Returns the windows on the workspace of an output, in the order of opening.
pub fn windows<'a>(state: &'a State, output: &str) -> impl Iterator<Item = &'a Window> {
    let workspace = shown(state, output);
    state.windows.iter().filter(move |window| Some(window.workspace) == workspace)
}

/// Returns the name of a window for the bar.
pub fn name(window: &Window) -> &str {
    let title = window.title.trim();
    if !title.is_empty() {
        return title;
    }
    // The last part of an app ID such as org.gnome.Nautilus is its name.
    window.app_id.rsplit('.').next().filter(|name| !name.is_empty()).unwrap_or("Untitled")
}

/// Returns the width of each name if `count` names share a width.
pub fn name_width(count: usize, available: f32) -> f32 {
    #[expect(clippy::cast_precision_loss, reason = "The number of windows is small")]
    let share = available / count.max(1) as f32;
    share.min(WIDEST).floor()
}

#[cfg(test)]
mod tests {
    use jamb_control::{OpenPanel, Output, Unread};

    use super::*;

    fn output(name: &str, workspace: u8) -> Output {
        Output { name: name.into(), workspace, active: false }
    }

    fn window(id: u64, workspace: u8, title: &str) -> Window {
        Window {
            id,
            workspace,
            title: title.into(),
            app_id: "org.example.Editor".into(),
            hidden: false,
            focused: false,
            handle: String::new(),
        }
    }

    fn state() -> State {
        State {
            outputs: vec![output("eDP-1", 3), output("DP-1", 1)],
            windows: vec![window(1, 3, "one"), window(2, 7, "two"), window(3, 3, "three")],
            ..State::default()
        }
    }

    #[test]
    fn the_time_has_the_day_and_the_date() {
        for (text, expected) in [
            ("2026-12-27T14:32:59", "Sun, Dec 27 14:32"),
            ("2027-01-01T09:05:00", "Fri, Jan 1 09:05"),
        ] {
            assert_eq!(time(text.parse().unwrap()), expected);
        }
    }

    #[test]
    fn the_mark_beside_the_clock_needs_a_new_notification() {
        let app = |name: &str, count| Unread { app: name.into(), count };
        let state = |unread| State { unread, ..State::default() };
        assert!(has_news(&state(vec![app("Mail", 0), app("Chat", 5)])));
        assert!(!has_news(&state(vec![app("Mail", 0)])));
        assert!(!has_news(&state(Vec::new())));
    }

    #[test]
    fn an_empty_workspace_shows_only_on_its_screen() {
        assert_eq!(workspaces(&state()), [1, 3, 7]);
        assert_eq!(workspaces(&State::default()), Vec::<u8>::new());
    }

    #[test]
    fn a_bar_names_the_windows_of_its_workspace() {
        let state = state();
        let names = |output| windows(&state, output).map(name).collect::<Vec<_>>();
        assert_eq!(names("eDP-1"), ["one", "three"]);
        assert_eq!(names("DP-1"), [""; 0]);
        assert_eq!(names("HDMI-1"), [""; 0]);
        assert_eq!(shown(&state, "eDP-1"), Some(3));
    }

    #[test]
    fn a_window_without_a_title_has_the_name_of_its_app() {
        assert_eq!(name(&window(1, 1, "  ")), "Editor");
        let unknown = Window { app_id: String::new(), ..window(1, 1, "") };
        assert_eq!(name(&unknown), "Untitled");
    }

    #[test]
    fn many_names_share_the_width() {
        for (count, expected) in [(0, WIDEST), (1, WIDEST), (4, WIDEST), (10, 100.0)] {
            assert!((name_width(count, 1000.0) - expected).abs() < f32::EPSILON, "{count}");
        }
    }

    #[test]
    fn the_clock_marks_the_panel_on_its_own_output() {
        let open = OpenPanel { panel: Panel::Clock, output: "eDP-1".into() };
        let state = State { panel: Some(open), ..State::default() };
        assert!(shows_panel(&state, Panel::Clock, "eDP-1"));
        assert!(!shows_panel(&state, Panel::Clock, "DP-1"));
        assert!(!shows_panel(&State::default(), Panel::Clock, "eDP-1"));
    }
}
