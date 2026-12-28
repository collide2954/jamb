//! The window in which the user chooses a screen or a window for an app.

use iced::widget::text::Wrapping;
use iced::widget::{Column, button, checkbox, column, container, row, space, text};
use iced::{Alignment, Border, Element, Fill, Font, Size};
use jamb_apps::App;
use jamb_control::State;
use jamb_look::{
    Colors, HEADER_HEIGHT, RADIUS, ROW_HEIGHT, SMALL_TEXT_SIZE, SPACE, SPACE_GROUPS, SPACE_INSIDE,
    TEXT_SIZE,
};
use jamb_widgets::{BOLD, Icon, LINE, cut, fill, filled, flat, icon, line, measure, paint, scroll};

use crate::source::{self, Kinds, Source};

const WIDTH: f32 = 480.0;

/// The highest number of rows on the screen.
const ROWS: usize = 12;

/// An action of the user in the window.
#[derive(Clone, Copy, Debug)]
pub enum Action {
    /// Chooses the row at this place.
    Choose(usize),
    /// Chooses the next or the previous row.
    Step(isize),
    Scroll(f32),
    /// Changes the box for a lasting permission.
    Remember,
    Share,
    Cancel,
}

/// The name of the list for its position.
pub const LIST: &str = "sources";

#[derive(Debug)]
pub struct Dialog {
    pub kinds: Kinds,
    /// The question to the user.
    heading: String,
    rows: Vec<Row>,
    /// The user has to choose a row. Otherwise, a key for the window below would share something.
    chosen: Option<Source>,
    /// The state of the box, or nothing if the app does not want a lasting permission.
    pub remember: Option<bool>,
    /// The part of the list above its visible area.
    pub offset: f32,
}

#[derive(Debug)]
struct Row {
    source: Source,
    name: String,
    /// The name of the app beside the title of its window.
    app: String,
}

impl Dialog {
    pub fn new(app_id: &str, kinds: Kinds, can_last: bool, state: &State, apps: &[App]) -> Self {
        let app =
            if app_id.is_empty() { "an unknown app".to_owned() } else { app_name(app_id, apps) };
        let mut dialog = Self {
            kinds,
            heading: heading(kinds, &app),
            rows: Vec::new(),
            chosen: None,
            remember: can_last.then_some(false),
            offset: 0.0,
        };
        dialog.follow(state, apps);
        dialog
    }

    /// Reads the sources again, and keeps the chosen one if it still exists.
    pub fn follow(&mut self, state: &State, apps: &[App]) {
        self.rows =
            source::all(state, self.kinds).into_iter().map(|it| describe(it, apps)).collect();
        let chosen = self.position();
        self.chosen = chosen.and_then(|index| Some(self.rows.get(index)?.source.clone()));
        self.offset = self.offset.min(length(self.rows.len()) - self.list_height()).max(0.0);
    }

    fn position(&self) -> Option<usize> {
        let same = |source: &Source| match (source, self.chosen.as_ref()?) {
            (Source::Window(window), Source::Window(chosen)) => {
                Some(window.handle == chosen.handle)
            }
            (source, chosen) => Some(source == chosen),
        };
        self.rows.iter().position(|row| same(&row.source) == Some(true))
    }

    pub const fn chosen(&self) -> Option<&Source> {
        self.chosen.as_ref()
    }

    pub fn choose(&mut self, index: usize) {
        self.chosen = self.rows.get(index).map(|row| row.source.clone());
    }

    /// Chooses the next or previous row, and makes it visible.
    pub fn step(&mut self, by: isize) {
        let last = self.rows.len().saturating_sub(1);
        let next = self.position().map_or(0, |index| index.saturating_add_signed(by).min(last));
        self.choose(next);
        let top = length(next);
        self.offset = self.offset.max(top + ROW_HEIGHT - self.list_height()).min(top);
    }

    fn list_height(&self) -> f32 {
        length(self.rows.len().clamp(1, ROWS))
    }

    pub fn size(&self) -> Size {
        let list = self.list_height() + 2.0 * SPACE_INSIDE;
        let foot = ROW_HEIGHT + 2.0 * SPACE;
        Size::new(WIDTH, HEADER_HEIGHT + LINE + list + LINE + foot)
    }

    pub fn view(&self, colors: Colors) -> Element<'_, Action> {
        let heading = text(&self.heading).font(BOLD).wrapping(Wrapping::None);
        let heading = container(heading).padding([0.0, SPACE]).center_y(HEADER_HEIGHT);
        let chosen = self.position();
        let rows = self.rows.iter().enumerate().map(|(index, row)| {
            let choose = Action::Choose(index);
            row.view(chosen == Some(index), colors).on_press(choose).into()
        });
        let list: Element<'_, Action> = if self.rows.is_empty() {
            let nothing = text("No windows").color(paint(colors.dim_text));
            container(nothing).padding([0.0, SPACE_INSIDE]).center_y(ROW_HEIGHT).into()
        } else {
            scroll(Column::with_children(rows).width(Fill).into(), colors)
                .id(LIST)
                .height(self.list_height())
                .on_scroll(|view| Action::Scroll(view.absolute_offset().y))
                .into()
        };
        let list = container(list).padding(SPACE_INSIDE).width(Fill);
        column![heading, line(colors), list, line(colors), self.foot(colors)].into()
    }

    fn foot(&self, colors: Colors) -> Element<'_, Action> {
        let remember = self.remember.map(|remember| {
            let keys = text("Space").size(SMALL_TEXT_SIZE).color(paint(colors.dim_text));
            row![check(remember, colors), keys].spacing(SPACE).align_y(Alignment::Center)
        });
        let named = |name| {
            let label = container(text(name)).center_y(Fill);
            button(label).padding([0.0, SPACE_GROUPS]).height(ROW_HEIGHT)
        };
        let cancel = named("Cancel")
            .on_press(Action::Cancel)
            .style(move |_, status| filled(false, colors, status));
        let share = named("Share")
            .on_press_maybe(self.chosen.is_some().then_some(Action::Share))
            .style(move |_, status| main_button(colors, status));
        let foot = row![remember, space().width(Fill), cancel, share].spacing(SPACE);
        container(foot.align_y(Alignment::Center)).padding(SPACE).into()
    }
}

impl Row {
    fn view(&self, selected: bool, colors: Colors) -> button::Button<'_, Action> {
        let (color, dim) = if selected {
            (colors.fill_text, colors.fill_text)
        } else {
            (colors.text, colors.dim_text)
        };
        let shape = match self.source {
            Source::Screen(_) => Icon::Monitor,
            Source::Window(_) => Icon::AppWindow,
        };
        let app = text(&self.app).size(SMALL_TEXT_SIZE).wrapping(Wrapping::None).color(paint(dim));
        let others = measure(&self.app, SMALL_TEXT_SIZE) + jamb_look::ICON_SIZE;
        let room = WIDTH - 4.0 * SPACE_INSIDE - 2.0 * SPACE - others;
        let name = cut(&self.name, room, |text| measure(text, TEXT_SIZE));
        let name = text(name).wrapping(Wrapping::None);
        let content = row![icon(shape), name, app].spacing(SPACE).align_y(Alignment::Center);
        button(container(content).center_y(Fill))
            .padding([0.0, SPACE_INSIDE])
            .width(Fill)
            .height(ROW_HEIGHT)
            .style(move |_, status| {
                let style =
                    if selected { fill(colors.accent_fill) } else { flat(colors, false, status) };
                let border = Border::default().rounded(RADIUS);
                button::Style { text_color: paint(color), border, ..style }
            })
    }
}

fn check<'a>(checked: bool, colors: Colors) -> Element<'a, Action> {
    checkbox(checked)
        .label("Remember this choice")
        .size(jamb_look::ICON_SIZE)
        .spacing(SPACE)
        .text_size(TEXT_SIZE)
        .icon(checkbox::Icon {
            font: Font::with_name("lucide"),
            code_point: char::from(Icon::Check),
            size: None,
            line_height: text::LineHeight::Relative(1.0),
            shaping: text::Shaping::Basic,
        })
        .on_toggle(|_| Action::Remember)
        .style(move |_, _| {
            let (background, border) = if checked {
                (colors.accent_fill, colors.accent_fill)
            } else {
                (colors.surface, colors.dim_text)
            };
            checkbox::Style {
                background: paint(background).into(),
                icon_color: paint(colors.fill_text),
                border: Border::default().rounded(RADIUS).width(1).color(paint(border)),
                text_color: Some(paint(colors.text)),
            }
        })
        .into()
}

/// The look of the main button. It is gray until the user has chosen a row.
fn main_button(colors: Colors, status: button::Status) -> button::Style {
    let border = Border::default().rounded(RADIUS);
    if status == button::Status::Disabled {
        let text_color = paint(colors.dim_text);
        return button::Style { text_color, border, ..fill(colors.selected) };
    }
    let pointed = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let light = colors.fill_text.with_opacity(if pointed { 0.1 } else { 0.0 });
    let color = light.over(colors.accent_fill);
    button::Style { text_color: paint(colors.fill_text), border, ..fill(color) }
}

#[expect(clippy::cast_precision_loss, reason = "The number of rows is small")]
fn length(rows: usize) -> f32 {
    rows as f32 * ROW_HEIGHT
}

fn heading(kinds: Kinds, app: &str) -> String {
    let start = match (kinds.screens, kinds.windows) {
        (true, false) => "Share a screen with",
        (false, true) => "Share a window with",
        _ => "Share a screen or a window with",
    };
    cut(&format!("{start} {app}"), WIDTH - 2.0 * SPACE, jamb_widgets::measure_bold)
}

/// Returns the name of an app from its desktop file, or else the last part of its ID.
fn app_name(app_id: &str, apps: &[App]) -> String {
    let known = apps.iter().find(|app| app.id.eq_ignore_ascii_case(app_id));
    known.map_or_else(
        || app_id.rsplit('.').next().unwrap_or(app_id).to_owned(),
        |app| app.name.clone(),
    )
}

fn describe(source: Source, apps: &[App]) -> Row {
    let (name, app) = match &source {
        Source::Screen(name) => (format!("Screen {name}"), String::new()),
        Source::Window(window) => {
            let app = app_name(&window.app_id, apps);
            match window.title.trim() {
                "" if app.is_empty() => ("Untitled".to_owned(), app),
                "" => (app, String::new()),
                title => (title.to_owned(), app),
            }
        }
    };
    Row { source, name, app }
}

#[cfg(test)]
mod tests {
    use jamb_control::{Output, Window};

    use super::*;

    const ALL: Kinds = Kinds { screens: true, windows: true };

    fn state(windows: u64) -> State {
        let window = |id: u64| Window {
            id,
            workspace: 1,
            title: format!("Window {id}"),
            app_id: "org.example.Editor".into(),
            hidden: false,
            focused: false,
            handle: format!("handle-{id}"),
        };
        State {
            outputs: vec![Output { name: "eDP-1".into(), workspace: 1, active: true }],
            windows: (1..=windows).map(window).collect(),
            recent: (1..=windows).collect(),
            ..State::default()
        }
    }

    fn apps() -> Vec<App> {
        let app = |id: &str, name: &str| App {
            id: id.into(),
            name: name.into(),
            words: Vec::new(),
            program: Vec::new(),
        };
        vec![app("org.example.Editor", "Text Editor"), app("org.example.Call", "Video Calls")]
    }

    #[test]
    fn the_question_names_the_app() {
        let heading = |id, kinds| Dialog::new(id, kinds, false, &state(1), &apps()).heading;
        let one = |screens| Kinds { screens, windows: !screens };
        assert_eq!(heading("org.example.Call", ALL), "Share a screen or a window with Video Calls");
        assert_eq!(heading("org.example.Other", one(true)), "Share a screen with Other");
        assert_eq!(heading("", one(false)), "Share a window with an unknown app");
    }

    #[test]
    fn nothing_is_chosen_until_the_user_does_it() {
        let mut dialog = Dialog::new("", ALL, false, &state(2), &apps());
        assert_eq!(dialog.chosen(), None);
        dialog.step(1);
        assert_eq!(dialog.chosen(), Some(&Source::Screen("eDP-1".into())));
        dialog.step(5);
        assert_eq!(dialog.position(), Some(2));
        dialog.step(-1);
        assert_eq!(dialog.position(), Some(1));
    }

    #[test]
    fn a_chosen_window_stays_chosen_until_it_closes() {
        let mut dialog = Dialog::new("", ALL, false, &state(3), &apps());
        dialog.choose(2);
        let mut other = state(3);
        other.windows[1].title = "Another title".into();
        other.recent = vec![2, 3, 1];
        dialog.follow(&other, &apps());
        assert_eq!(dialog.position(), Some(1));
        let Some(Source::Window(window)) = dialog.chosen() else { panic!() };
        assert_eq!((window.handle.as_str(), window.title.as_str()), ("handle-2", "Another title"));
        dialog.follow(&state(1), &apps());
        assert_eq!(dialog.chosen(), None);
    }

    #[test]
    fn a_long_list_scrolls_to_the_chosen_row() {
        let mut dialog = Dialog::new("", ALL, true, &state(20), &apps());
        let visible = length(ROWS);
        assert!((dialog.list_height() - visible).abs() < 0.1);
        dialog.step(1);
        dialog.step(14);
        assert!((dialog.offset - (length(15) - visible)).abs() < 0.1);
        dialog.step(-14);
        assert!(dialog.offset.abs() < 0.1);
        dialog.step(50);
        dialog.follow(&state(2), &apps());
        assert!(dialog.offset.abs() < 0.1);
    }

    #[test]
    fn a_row_has_the_title_and_the_app() {
        let describe = |app_id: &str, title: &str| {
            let window =
                source::Window { handle: "a".into(), app_id: app_id.into(), title: title.into() };
            let row = describe(Source::Window(window), &apps());
            (row.name, row.app)
        };
        let row = |name: &str, app: &str| (name.to_owned(), app.to_owned());
        assert_eq!(describe("org.example.Editor", "Notes"), row("Notes", "Text Editor"));
        assert_eq!(describe("org.example.Editor", " "), row("Text Editor", ""));
        assert_eq!(describe("", ""), row("Untitled", ""));
    }
}
