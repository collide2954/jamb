//! The bar of Jamb at the top of each screen.

mod clock;
mod model;

use std::collections::BTreeMap;

use anyhow::{Context, Result};
use iced::futures::channel::mpsc::UnboundedReceiver;
use iced::widget::text::Wrapping;
use iced::widget::{Space, button, column, container, mouse_area, responsive, row, space, text};
use iced::window::settings::PlatformSpecific;
use iced::{Alignment, Element, Fill, Size, Task, Theme, theme, window};
use jamb_control::{BAR_HEIGHT, Command, Panel, Sender, State, Window};
use jamb_look::{Colors, SPACE, SPACE_INSIDE, TEXT_SIZE, colors};
use jamb_widgets::{Icon, cut, flat, icon, measure, paint};

/// The height of the bar above its line.
#[expect(clippy::cast_precision_loss, reason = "The height is a small number")]
const HEIGHT: f32 = BAR_HEIGHT as f32 - 1.0;

#[derive(Debug)]
struct Bar {
    sender: Sender,
    state: State,
    clock: String,
    /// The window of each bar and the name of its output.
    bars: BTreeMap<window::Id, String>,
}

#[derive(Clone, Debug)]
enum Message {
    State(State),
    /// The compositor has ended.
    End,
    Minute,
    Send(Command),
    Opened,
}

fn main() -> Result<()> {
    let (sender, states) =
        jamb_control::connect().context("Could not connect to the compositor")?;
    let states = jamb_widgets::listen(states, |state| state.map_or(Message::End, Message::State));
    let connection = jamb_widgets::once((sender, states));
    let start = move || {
        let (sender, states) = connection();
        Bar::new(sender, states)
    };
    iced::daemon(start, Bar::update, Bar::view)
        .settings(jamb_widgets::settings_with_icons("jamb-bar"))
        .title(Bar::title)
        .style(Bar::style)
        .run()?;
    Ok(())
}

impl Bar {
    fn new(sender: Sender, states: UnboundedReceiver<Message>) -> (Self, Task<Message>) {
        let bar =
            Self { sender, state: State::default(), clock: clock::now(), bars: BTreeMap::new() };
        let minutes = Task::run(clock::minutes(), |()| Message::Minute);
        (bar, Task::batch([Task::stream(states), minutes]))
    }

    fn title(&self, bar: window::Id) -> String {
        self.bars.get(&bar).cloned().unwrap_or_default()
    }

    fn colors(&self) -> Colors {
        colors(self.state.scheme)
    }

    fn style(&self, _theme: &Theme) -> theme::Style {
        let colors = self.colors();
        theme::Style { background_color: paint(colors.surface), text_color: paint(colors.text) }
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::State(state) => {
                self.state = state;
                self.follow_outputs()
            }
            Message::End => iced::exit(),
            Message::Minute => {
                self.clock = clock::now();
                Task::none()
            }
            Message::Send(command) => {
                if self.sender.send(&command).is_err() {
                    iced::exit()
                } else {
                    Task::none()
                }
            }
            Message::Opened => Task::none(),
        }
    }

    /// Opens a bar on each new output, and closes the bars of the disconnected ones.
    fn follow_outputs(&mut self) -> Task<Message> {
        let (missing, extra) = model::difference(&self.state, &self.bars);
        let mut tasks = Vec::new();
        for output in missing {
            let (id, open) = window::open(window::Settings {
                size: Size::new(1280.0, HEIGHT + 1.0),
                decorations: false,
                exit_on_close_request: false,
                platform_specific: PlatformSpecific {
                    application_id: "jamb-bar".into(),
                    ..PlatformSpecific::default()
                },
                ..window::Settings::default()
            });
            self.bars.insert(id, output);
            tasks.push(open.map(|_| Message::Opened));
        }
        for id in extra {
            self.bars.remove(&id);
            tasks.push(window::close(id));
        }
        Task::batch(tasks)
    }

    fn view(&self, bar: window::Id) -> Element<'_, Message> {
        let Some(output) = self.bars.get(&bar) else {
            return space().into();
        };
        let colors = self.colors();
        let shown = model::shown(&self.state, output);
        let workspaces = model::workspaces(&self.state).into_iter().map(|workspace| {
            let command = Command::Show { output: output.clone(), workspace };
            let number = text(workspace.to_string()).width(HEIGHT).align_x(Alignment::Center);
            item(number.into(), colors, shown == Some(workspace))
                .on_press(Message::Send(command))
                .into()
        });
        let names = responsive(move |size| {
            let windows: Vec<&Window> = model::windows(&self.state, output).collect();
            let width = model::name_width(windows.len(), size.width);
            row(windows.into_iter().map(|window| name(window, width, colors))).into()
        });
        let content = row![row(workspaces), Space::new().width(SPACE), names, self.clock(output)]
            .height(HEIGHT)
            .align_y(Alignment::Center);
        let line =
            container(space()).width(Fill).height(1).style(move |_| paint(colors.line).into());
        column![content, line].into()
    }

    /// The clock with the number of new notifications. A click opens or closes its panel.
    fn clock(&self, output: &str) -> Element<'_, Message> {
        let new = (self.state.unread > 0).then(|| {
            row![icon(Icon::Bell), text(self.state.unread)]
                .spacing(SPACE_INSIDE)
                .align_y(Alignment::Center)
        });
        let content = row![new, text(&self.clock)].spacing(SPACE).align_y(Alignment::Center);
        let command = Command::Panel { panel: Panel::Clock, output: output.to_owned() };
        item(
            container(content).padding([0.0, SPACE]).into(),
            self.colors(),
            model::shows_panel(&self.state, Panel::Clock, output),
        )
        .on_press(Message::Send(command))
        .into()
    }
}

/// The name of a window. A click focuses the window, and a middle click hides it.
fn name(window: &Window, width: f32, colors: Colors) -> Element<'_, Message> {
    let color = if window.hidden { colors.dim_text } else { colors.text };
    let label = cut(model::name(window), width - 2.0 * SPACE, |text| measure(text, TEXT_SIZE));
    let label = text(label).wrapping(Wrapping::None).color(paint(color));
    let label = container(label).padding([0.0, SPACE]).width(width).clip(true);
    let focus = Message::Send(Command::Focus { id: window.id });
    let hide = Message::Send(Command::Hide { id: window.id });
    mouse_area(item(label.into(), colors, window.focused).on_press(focus))
        .on_middle_press(hide)
        .into()
}

/// An item of the bar over its full height.
fn item(
    content: Element<'_, Message>,
    colors: Colors,
    selected: bool,
) -> button::Button<'_, Message> {
    let content = container(content).center_y(Fill);
    button(content).padding(0).height(HEIGHT).style(move |_, status| flat(colors, selected, status))
}
