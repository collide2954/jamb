//! The launcher of Jamb. It lists the windows, the apps and the actions of the desktop with their keys.

mod items;

use std::env;

use anyhow::{Context, Result, bail};
use iced::advanced::widget::Id;
use iced::futures::channel::mpsc::UnboundedReceiver;
use iced::keyboard::{self, Key, key::Named};
use iced::mouse::ScrollDelta;
use iced::widget::text::Wrapping;
use iced::widget::{column, container, mouse_area, operation, row, space, text, text_input};
use iced::window::settings::PlatformSpecific;
use iced::{
    Alignment, Background, Border, Color, Element, Event, Fill, Size, Task, Theme, event, theme,
    window,
};
use jamb_apps::{App, Languages};
use jamb_control::{Command, Sender, State};
use jamb_look::{
    Colors, HEADER_HEIGHT, RADIUS, ROW_HEIGHT, SMALL_TEXT_SIZE, SPACE, SPACE_INSIDE, TEXT_SIZE,
    colors,
};
use jamb_widgets::{cut, keep_places, measure, paint};

use crate::items::{Item, List, ROWS, Selection};

const WIDTH: f32 = 640.0;

/// The width of the line between the field and the rows.
const LINE: f32 = 1.0;

const FIELD: &str = "query";

#[derive(Debug)]
struct Launcher {
    sender: Sender,
    list: List,
    state: State,
    apps: Vec<App>,
    items: Vec<Item>,
    query: String,
    /// The positions of the matching items.
    found: Vec<usize>,
    selection: Selection,
}

#[derive(Clone, Debug)]
enum Message {
    State(State),
    Query(String),
    Step(isize),
    Scroll(ScrollDelta),
    /// The pointer moved over a row of the screen.
    Point(usize),
    /// Runs the selected row.
    Accept,
    End,
}

fn main() -> Result<()> {
    let list = match env::args().nth(1).as_deref() {
        None => List::All,
        Some("windows") => List::Windows,
        Some("keys") => List::Keys,
        Some(other) => bail!("The list `{other}` does not exist. The lists are windows and keys."),
    };
    let (sender, mut states) =
        jamb_control::connect().context("Could not connect to the compositor")?;
    // With the first state, the window has its final size from the start.
    let state = states.next().context("The compositor sent no state")??;
    let launcher = Launcher::new(sender, list, state, jamb_apps::load(&Languages::of_user()));
    let size = launcher.size();
    let states = jamb_widgets::listen(states, |state| state.map_or(Message::End, Message::State));
    let start = jamb_widgets::once((launcher, states));
    let program = iced::application(move || boot(start()), Launcher::update, Launcher::view)
        .settings(jamb_widgets::settings("jamb-launcher"))
        .window(window::Settings {
            size,
            decorations: false,
            platform_specific: PlatformSpecific {
                application_id: "jamb-launcher".into(),
                ..PlatformSpecific::default()
            },
            ..window::Settings::default()
        })
        .title(Launcher::title)
        .style(Launcher::style)
        .subscription(|_| event::listen_with(shortcut));
    jamb_widgets::end(program.run())?;
    Ok(())
}

fn boot((launcher, states): (Launcher, UnboundedReceiver<Message>)) -> (Launcher, Task<Message>) {
    (launcher, Task::batch([Task::stream(states), operation::focus(Id::new(FIELD))]))
}

/// Reads the keys that do not belong to the field.
fn shortcut(event: Event, _status: event::Status, _window: window::Id) -> Option<Message> {
    let Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) = event else {
        return None;
    };
    let page = isize::try_from(ROWS).unwrap_or(isize::MAX);
    match key.as_ref() {
        Key::Named(Named::ArrowDown) => Some(Message::Step(1)),
        Key::Named(Named::ArrowUp) => Some(Message::Step(-1)),
        Key::Named(Named::PageDown) => Some(Message::Step(page)),
        Key::Named(Named::PageUp) => Some(Message::Step(-page)),
        Key::Named(Named::Enter) => Some(Message::Accept),
        Key::Named(Named::Escape) => Some(Message::End),
        Key::Character("n") if modifiers.control() => Some(Message::Step(1)),
        Key::Character("p") if modifiers.control() => Some(Message::Step(-1)),
        _ => None,
    }
}

impl Launcher {
    fn new(sender: Sender, list: List, state: State, apps: Vec<App>) -> Self {
        let mut launcher = Self {
            sender,
            list,
            state,
            apps,
            items: Vec::new(),
            query: String::new(),
            found: Vec::new(),
            selection: Selection::default(),
        };
        launcher.read_items();
        launcher
    }

    fn title(&self) -> String {
        match self.list {
            List::All => "Launcher",
            List::Windows => "Windows",
            List::Keys => "Keys",
        }
        .into()
    }

    fn style(&self, _theme: &Theme) -> theme::Style {
        let colors = self.colors();
        theme::Style { background_color: paint(colors.surface), text_color: paint(colors.text) }
    }

    fn colors(&self) -> Colors {
        colors(self.state.scheme)
    }

    /// Reads the rows from the state, and keeps the selected one if it still exists.
    fn read_items(&mut self) {
        let selected = self.selected().map(|item| item.command.clone());
        let mut items = items::items(self.list, &self.state, &self.apps);
        // A new window comes after all rows, so that a click does not hit another one.
        keep_places(&self.items, &mut items, |one, other| one.command == other.command);
        self.items = items;
        self.found = items::matches(&self.items, &self.query);
        let same =
            |index: &usize| self.items.get(*index).map(|item| &item.command) == selected.as_ref();
        let row = self.found.iter().position(same).unwrap_or(self.selection.row);
        self.selection.select(row, self.found.len());
    }

    fn selected(&self) -> Option<&Item> {
        self.items.get(*self.found.get(self.selection.row)?)
    }

    fn size(&self) -> Size {
        #[expect(clippy::cast_precision_loss, reason = "The number of rows is small")]
        let rows = self.found.len().clamp(1, ROWS) as f32;
        Size::new(WIDTH, HEADER_HEIGHT + LINE + rows * ROW_HEIGHT + 2.0 * SPACE_INSIDE)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        let count = self.found.len();
        let size = self.size();
        match message {
            Message::State(state) => {
                self.state = state;
                self.read_items();
            }
            Message::Query(query) => {
                self.query = query;
                self.found = items::matches(&self.items, &self.query);
                self.selection = Selection::default();
            }
            Message::Step(by) => self.selection.step(by, count),
            Message::Scroll(delta) => {
                let lines = match delta {
                    ScrollDelta::Lines { y, .. } => y * 3.0,
                    ScrollDelta::Pixels { y, .. } => y / ROW_HEIGHT,
                };
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "A step of the wheel is small"
                )]
                self.selection.scroll(-lines.round() as isize, count);
            }
            Message::Point(row) => self.selection.select(self.selection.top + row, count),
            Message::Accept => {
                let Some(command) = self.selected().map(|item| item.command.clone()) else {
                    return Task::none();
                };
                return self.send(&command);
            }
            Message::End => return iced::exit(),
        }
        let new = self.size();
        if new == size {
            return Task::none();
        }
        window::latest().and_then(move |id| window::resize(id, new))
    }

    /// Sends the command of a row. The launcher then has nothing left to do.
    fn send(&mut self, command: &Command) -> Task<Message> {
        // Without a compositor, the launcher ends as well.
        let _ = self.sender.send(command);
        iced::exit()
    }

    fn view(&self) -> Element<'_, Message> {
        let colors = self.colors();
        let line =
            container(space()).width(Fill).height(LINE).style(move |_| paint(colors.line).into());
        let rows = self
            .found
            .iter()
            .enumerate()
            .skip(self.selection.top)
            .take(ROWS)
            .filter_map(|(row, index)| Some((row, self.items.get(*index)?)))
            .map(|(row, item)| self.row(row, item, colors));
        let rows = if self.found.is_empty() {
            let nothing = if self.query.is_empty() { "No windows" } else { "No matches" };
            let nothing = text(nothing).color(paint(colors.dim_text));
            column![container(nothing).padding([0.0, SPACE_INSIDE]).center_y(ROW_HEIGHT)]
        } else {
            column(rows)
        };
        let rows = container(rows.width(Fill)).padding([SPACE_INSIDE, 0.0]);
        let rows = row![space().width(SPACE_INSIDE), rows, self.position(colors)];
        column![self.field(colors), line, mouse_area(rows).on_scroll(Message::Scroll)].into()
    }

    fn field(&self, colors: Colors) -> Element<'_, Message> {
        let contents = match self.list {
            List::All => "Search",
            List::Windows => "Windows",
            List::Keys => "Keys",
        };
        let field = text_input(contents, &self.query)
            .id(Id::new(FIELD))
            .on_input(Message::Query)
            .padding([0.0, SPACE])
            .style(move |_, _| text_input::Style {
                background: Background::Color(Color::TRANSPARENT),
                border: Border::default(),
                icon: paint(colors.text),
                placeholder: paint(colors.dim_text),
                value: paint(colors.text),
                selection: paint(colors.accent.with_opacity(0.4)),
            });
        container(field).center_y(HEADER_HEIGHT).into()
    }

    fn row<'a>(&'a self, row: usize, item: &'a Item, colors: Colors) -> Element<'a, Message> {
        let selected = row == self.selection.row;
        let (color, dim) = if selected {
            (colors.fill_text, colors.fill_text)
        } else {
            (colors.text, colors.dim_text)
        };
        let small = |content: &'a str| {
            text(content).size(SMALL_TEXT_SIZE).wrapping(Wrapping::None).color(paint(dim))
        };
        let others = measure(&item.detail, SMALL_TEXT_SIZE) + measure(&item.keys, SMALL_TEXT_SIZE);
        let width = WIDTH - 4.0 * SPACE_INSIDE - 3.0 * SPACE - others;
        let name = cut(&item.name, width, |text| measure(text, TEXT_SIZE));
        let name = text(name).wrapping(Wrapping::None).color(paint(color));
        let content = row![name, small(&item.detail), space().width(Fill), small(&item.keys)]
            .spacing(SPACE)
            .align_y(Alignment::Center);
        let content =
            container(content).padding([0.0, SPACE_INSIDE]).center_y(ROW_HEIGHT).style(move |_| {
                container::Style {
                    background: selected.then(|| Background::Color(paint(colors.accent_fill))),
                    border: Border::default().rounded(RADIUS),
                    ..container::Style::default()
                }
            });
        mouse_area(content)
            .on_move(move |_| Message::Point(row.saturating_sub(self.selection.top)))
            .on_press(Message::Accept)
            .into()
    }

    /// Shows which part of a long list is on the screen.
    #[expect(clippy::cast_precision_loss, reason = "The number of rows is small")]
    fn position(&self, colors: Colors) -> Element<'_, Message> {
        let count = self.found.len();
        if count <= ROWS {
            return space().width(SPACE_INSIDE).into();
        }
        let height = ROWS as f32 * ROW_HEIGHT;
        let part = |rows: usize| height * rows as f32 / count as f32;
        let mark = container(space())
            .width(SPACE_INSIDE / 2.0)
            .height(part(ROWS))
            .style(move |_| paint(colors.dim_text).into());
        let above = space().height(part(self.selection.top) + SPACE_INSIDE);
        container(column![above, mark]).width(SPACE_INSIDE).center_x(SPACE_INSIDE).into()
    }
}
