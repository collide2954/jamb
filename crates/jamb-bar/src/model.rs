//! The content of the bar, without any widgets.

use std::collections::BTreeMap;

use jamb_control::{Panel, State, Window};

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

/// Compares the outputs with the bars. Returns the outputs without a bar and the bars without an output.
pub fn difference<Id: Copy>(state: &State, bars: &BTreeMap<Id, String>) -> (Vec<String>, Vec<Id>) {
    let missing = state.outputs.iter().map(|output| &output.name);
    let missing = missing.filter(|name| !bars.values().any(|bar| bar == *name)).cloned();
    let extra =
        bars.iter().filter(|(_, bar)| !state.outputs.iter().any(|output| output.name == **bar));
    (missing.collect(), extra.map(|(id, _)| *id).collect())
}

#[cfg(test)]
mod tests {
    use jamb_control::OpenPanel;
    use jamb_control::Output;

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
    fn each_screen_gets_one_bar() {
        let bars = BTreeMap::from([(1, "eDP-1".to_owned()), (2, "HDMI-1".to_owned())]);
        assert_eq!(difference(&state(), &bars), (vec!["DP-1".to_owned()], vec![2]));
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
