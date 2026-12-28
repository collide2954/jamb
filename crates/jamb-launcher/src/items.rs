//! The rows of the lists and the filter, without any widgets.

use jamb_apps::App;
use jamb_control::{Action, Command, State, Window};

/// The highest number of rows on the screen.
pub const ROWS: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum List {
    /// Windows, apps and actions.
    All,
    Windows,
    Keys,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub name: String,
    /// Secondary text beside the name.
    pub detail: String,
    /// The shortcuts of the same action.
    pub keys: String,
    /// What Enter and a click do.
    pub command: Command,
    /// All names in lower case.
    names: Vec<String>,
    /// Other words that the filter finds, in lower case.
    words: Vec<String>,
}

impl Item {
    fn new(name: String, command: Command) -> Self {
        let names = vec![name.to_lowercase()];
        Self { name, detail: String::new(), keys: String::new(), command, names, words: Vec::new() }
    }

    /// Rates a word of the query. A lower number is better, and nothing is a word that the item does not have.
    fn rate(&self, word: &str) -> Option<usize> {
        let starts = |text: &String| text.starts_with(word);
        let has_start = |text: &String| {
            text.split(|letter: char| !letter.is_alphanumeric()).any(|part| part.starts_with(word))
        };
        let contains = |text: &String| text.contains(word);
        [
            self.names.iter().any(starts),
            self.names.iter().any(has_start),
            self.names.iter().any(contains),
            self.words.iter().any(has_start),
            self.words.iter().any(contains),
        ]
        .iter()
        .position(|found| *found)
    }
}

/// Returns the rows of a list without a filter.
pub fn items(list: List, state: &State, apps: &[App]) -> Vec<Item> {
    let windows = windows(state, apps);
    match list {
        List::All => {
            let actions = state.actions.iter().filter(|action| {
                // An app has the shortcut that starts it in its own row, and the launcher is already open.
                action.action != "launcher" && !apps.iter().any(|app| starts(action, app))
            });
            let actions = actions.map(|action| run(action, action.name.clone()));
            windows.chain(apps.iter().map(|app| start(app, state))).chain(actions).collect()
        }
        List::Windows => windows.collect(),
        List::Keys => {
            let name = |action: &Action| match apps.iter().find(|app| starts(action, app)) {
                Some(app) => format!("Open {}", app.name),
                None => action.name.clone(),
            };
            state.actions.iter().map(|action| run(action, name(action))).collect()
        }
    }
}

/// The windows by their last use. The focused one is the last, so that Enter returns to the window before it.
fn windows<'a>(state: &'a State, apps: &'a [App]) -> impl Iterator<Item = Item> + 'a {
    let find = |id: &u64| state.windows.iter().find(|window| window.id == *id);
    let (focused, others): (Vec<&Window>, Vec<&Window>) =
        state.recent.iter().filter_map(find).partition(|window| window.focused);
    let shown = state.outputs.iter().find(|output| output.active).map(|output| output.workspace);
    others.into_iter().chain(focused).map(move |window| {
        let known = apps.iter().find(|app| app.id.eq_ignore_ascii_case(&window.app_id));
        let app = known.map_or_else(
            || window.app_id.rsplit('.').next().unwrap_or_default().to_owned(),
            |app| app.name.clone(),
        );
        let title = window.title.trim();
        let mut item = Item::new(
            if title.is_empty() { app.clone() } else { title.to_owned() },
            Command::Focus { id: window.id },
        );
        let place = if window.hidden {
            Some("hidden".to_owned())
        } else if Some(window.workspace) == shown {
            None
        } else {
            Some(format!("workspace {}", window.workspace))
        };
        let app_name = (!title.is_empty()).then(|| app.clone());
        let details: Vec<String> = app_name.into_iter().chain(place).collect();
        item.detail = details.join(", ");
        item.words.push(item.detail.to_lowercase());
        item.names.push(app.to_lowercase());
        item
    })
}

fn start(app: &App, state: &State) -> Item {
    let command = Command::Start { app: app.id.clone(), program: app.program.clone() };
    let mut item = Item::new(app.name.clone(), command);
    let keys = state.actions.iter().filter(|action| starts(action, app));
    item.keys = keys.flat_map(|action| action.keys.clone()).collect::<Vec<_>>().join(", ");
    item.words = app.words.iter().map(|word| word.to_lowercase()).collect();
    item.words.push(app.id.to_lowercase());
    item
}

fn run(action: &Action, name: String) -> Item {
    let mut item = Item::new(name, Command::Run { action: action.action.clone() });
    item.keys = action.keys.join(", ");
    item.words = action.keys.iter().map(|keys| keys.to_lowercase()).collect();
    item
}

/// The action starts this app.
fn starts(action: &Action, app: &App) -> bool {
    let Some(command) = action.action.strip_prefix("run ") else {
        return false;
    };
    let base = |program: &str| program.rsplit('/').next().unwrap_or_default().to_owned();
    let mut words = command.split(' ');
    let same = app.program.first().map(|program| base(program)) == words.next().map(base);
    // Flatpak and the terminal start many apps.
    let shared = app.program.iter().any(|word| word == "--" || word == "run");
    if shared { same && words.any(|word| word == app.id) } else { same }
}

/// Returns the positions of the items that match a query, the best one first.
pub fn matches(items: &[Item], query: &str) -> Vec<usize> {
    let query = query.to_lowercase();
    let mut rated: Vec<(usize, usize)> = items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let rates = query.split_whitespace().map(|word| item.rate(word));
            Some((rates.sum::<Option<usize>>()?, index))
        })
        .collect();
    rated.sort_unstable();
    rated.into_iter().map(|(_, index)| index).collect()
}

/// The selected row and the part of a long list that is on the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub row: usize,
    /// The first row on the screen.
    pub top: usize,
}

impl Selection {
    /// Moves by a number of rows and stops at both ends.
    pub fn step(&mut self, by: isize, count: usize) {
        self.select(self.row.saturating_add_signed(by), count);
    }

    /// Selects a row, or the last one if the list is shorter.
    pub fn select(&mut self, row: usize, count: usize) {
        self.row = row.min(count.saturating_sub(1));
        self.top = self.top.clamp((self.row + 1).saturating_sub(ROWS), self.row);
        self.top = self.top.min(count.saturating_sub(ROWS));
    }

    /// Moves the view. The selected row stays on the screen.
    pub fn scroll(&mut self, by: isize, count: usize) {
        self.top = self.top.saturating_add_signed(by).min(count.saturating_sub(ROWS));
        self.row = self.row.clamp(self.top, self.top + ROWS - 1).min(count.saturating_sub(1));
    }
}

#[cfg(test)]
mod tests {
    use jamb_control::Output;
    use proptest::prelude::*;

    use super::*;

    fn app(id: &str, name: &str, words: &[&str], program: &str) -> App {
        App {
            id: id.into(),
            name: name.into(),
            words: words.iter().map(|word| (*word).into()).collect(),
            program: program.split(' ').map(str::to_owned).collect(),
        }
    }

    fn apps() -> Vec<App> {
        vec![
            app("org.example.Files", "Files", &["File Manager", "folder"], "files --new"),
            app(
                "com.google.Chrome",
                "Google Chrome",
                &["Web Browser"],
                "/usr/bin/flatpak run com.google.Chrome",
            ),
            app("org.gnome.Ptyxis", "Terminal", &["shell"], "ptyxis"),
            app("top", "Top", &["Monitor"], "ptyxis --new-window -- top"),
        ]
    }

    fn window(id: u64, workspace: u8, title: &str, app_id: &str) -> Window {
        Window {
            id,
            workspace,
            title: title.into(),
            app_id: app_id.into(),
            hidden: id == 3,
            focused: id == 1,
            handle: String::new(),
        }
    }

    fn action(action: &str, name: &str, keys: &[&str]) -> Action {
        let keys = keys.iter().map(|keys| (*keys).into()).collect();
        Action { action: action.into(), name: name.into(), keys }
    }

    fn state() -> State {
        State {
            outputs: vec![Output { name: "eDP-1".into(), workspace: 1, active: true }],
            windows: vec![
                window(1, 1, "notes.txt", "org.example.Editor"),
                window(2, 4, "Downloads", "org.example.Files"),
                window(3, 1, "", "org.example.Files"),
            ],
            recent: vec![1, 3, 2],
            actions: vec![
                action("launcher", "Open the launcher", &["Super+Space"]),
                action("close", "Close the window", &["Super+Q", "Super+W"]),
                action("run ptyxis --new-window", "Run ptyxis --new-window", &["Super+Enter"]),
                action("run flatpak run com.google.Chrome", "Run flatpak", &["Super+B"]),
            ],
            ..State::default()
        }
    }

    fn rows(list: List, query: &str) -> Vec<String> {
        let items = items(list, &state(), &apps());
        matches(&items, query)
            .into_iter()
            .map(|index| {
                format!("{}|{}|{}", items[index].name, items[index].detail, items[index].keys)
            })
            .collect()
    }

    #[test]
    fn the_launcher_lists_windows_then_apps_then_actions() {
        assert_eq!(
            rows(List::All, ""),
            [
                "Files|hidden|",
                "Downloads|Files, workspace 4|",
                "notes.txt|Editor|",
                "Files||",
                "Google Chrome||Super+B",
                "Terminal||Super+Enter",
                "Top||",
                "Close the window||Super+Q, Super+W",
            ]
        );
    }

    #[test]
    fn the_window_list_ends_with_the_focused_window() {
        assert_eq!(
            rows(List::Windows, ""),
            ["Files|hidden|", "Downloads|Files, workspace 4|", "notes.txt|Editor|"]
        );
        assert_eq!(items(List::Windows, &state(), &[])[1].command, Command::Focus { id: 2 });
    }

    #[test]
    fn the_key_list_has_each_action_with_its_keys() {
        assert_eq!(
            rows(List::Keys, ""),
            [
                "Open the launcher||Super+Space",
                "Close the window||Super+Q, Super+W",
                "Open Terminal||Super+Enter",
                "Open Google Chrome||Super+B",
            ]
        );
        let keys = items(List::Keys, &state(), &apps());
        assert_eq!(keys[2].command, Command::Run { action: "run ptyxis --new-window".into() });
    }

    #[test]
    fn a_better_match_is_higher_and_a_window_is_above_its_app() {
        assert_eq!(
            rows(List::All, "file"),
            ["Files|hidden|", "Downloads|Files, workspace 4|", "Files||"]
        );
        assert_eq!(rows(List::All, "CHR"), ["Google Chrome||Super+B"]);
        assert_eq!(rows(List::All, "web goo"), ["Google Chrome||Super+B"]);
        assert_eq!(rows(List::All, "erminal"), ["Terminal||Super+Enter"]);
        assert_eq!(rows(List::All, "workspace"), ["Downloads|Files, workspace 4|"]);
        assert_eq!(rows(List::Keys, "super+w"), ["Close the window||Super+Q, Super+W"]);
        assert_eq!(rows(List::All, "file nothing"), [""; 0]);
    }

    #[test]
    fn the_selection_stays_on_the_screen() {
        let mut selection = Selection::default();
        selection.step(-1, 30);
        assert_eq!(selection, Selection { row: 0, top: 0 });
        selection.step(12, 30);
        assert_eq!(selection, Selection { row: 12, top: 1 });
        selection.step(isize::MAX, 30);
        assert_eq!(selection, Selection { row: 29, top: 18 });
        selection.step(-1, 30);
        assert_eq!(selection, Selection { row: 28, top: 18 });
        selection.scroll(-10, 30);
        assert_eq!(selection, Selection { row: 19, top: 8 });
        selection.select(19, 5);
        assert_eq!(selection, Selection { row: 4, top: 0 });
        selection.step(1, 0);
        assert_eq!(selection, Selection::default());
    }

    proptest! {
        #[test]
        fn each_step_keeps_the_selected_row_visible(
            steps in prop::collection::vec((any::<bool>(), -40isize..40, 0usize..40), 0..30),
        ) {
            let mut selection = Selection::default();
            for (scrolls, by, count) in steps {
                // The list changes its length before each step, as the filter does.
                selection.select(selection.row, count);
                if scrolls { selection.scroll(by, count) } else { selection.step(by, count) }
                prop_assert!(selection.row < count.max(1));
                prop_assert!((selection.top..selection.top + ROWS).contains(&selection.row));
                prop_assert!(selection.top + ROWS <= count.max(ROWS));
            }
        }

        #[test]
        fn a_longer_query_finds_no_new_rows(query in "[a-z +]{0,6}", more in "[a-z]{1,2}") {
            let items = items(List::All, &state(), &apps());
            let all = matches(&items, &query);
            for index in matches(&items, &format!("{query}{more}")) {
                prop_assert!(all.contains(&index));
            }
        }
    }
}
