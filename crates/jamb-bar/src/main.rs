//! The bar of Jamb at the top of each screen.

mod clock;
mod model;

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::{process, thread};

use anyhow::{Context, Result};
use iced::advanced::graphics::text::Paragraph;
use iced::advanced::text::{self as core_text, LineHeight, Paragraph as _, Shaping};
use iced::futures::channel::mpsc::{UnboundedReceiver, unbounded};
use iced::widget::{Space, button, column, container, mouse_area, responsive, row, space, text};
use iced::window::settings::PlatformSpecific;
use iced::{
    Alignment, Background, Border, Element, Fill, Font, Pixels, Settings, Size, Task, Theme, theme,
    window,
};
use jamb_control::{BAR_HEIGHT, Command, Sender, State, States, Window};
use jamb_look::{Color, Colors, FONT, RADIUS, TEXT_SIZE, colors};

/// The space at the left and the right of a text in a button.
const PADDING: f32 = 8.0;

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
    let boot = Mutex::new(Some((sender, listen(states))));
    let settings = Settings {
        id: Some("jamb-bar".into()),
        default_font: Font::with_name(FONT),
        default_text_size: Pixels(TEXT_SIZE),
        ..Settings::default()
    };
    let start = move || {
        let connection = boot.lock().ok().and_then(|mut boot| boot.take());
        let Some((sender, states)) = connection else {
            // iced starts a program only once.
            process::exit(1);
        };
        Bar::new(sender, states)
    };
    iced::daemon(start, Bar::update, Bar::view)
        .settings(settings)
        .title(Bar::title)
        .style(Bar::style)
        .run()?;
    Ok(())
}

/// Reads the states of the compositor in a thread.
fn listen(states: States) -> UnboundedReceiver<Message> {
    let (sender, receiver) = unbounded();
    thread::spawn(move || {
        for state in states.map_while(Result::ok) {
            if sender.unbounded_send(Message::State(state)).is_err() {
                return;
            }
        }
        let _ = sender.unbounded_send(Message::End);
    });
    receiver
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
        let clock = container(text(&self.clock)).padding([0.0, PADDING]);
        let content = row![row(workspaces), Space::new().width(PADDING), names, clock]
            .height(HEIGHT)
            .align_y(Alignment::Center);
        let line =
            container(space()).width(Fill).height(1).style(move |_| paint(colors.line).into());
        column![content, line].into()
    }
}

/// The name of a window. A click focuses the window, and a middle click hides it.
fn name(window: &Window, width: f32, colors: Colors) -> Element<'_, Message> {
    let color = if window.hidden { colors.dim_text } else { colors.text };
    let label = model::cut(model::name(window), width - 2.0 * PADDING, measure);
    let label = text(label).wrapping(core_text::Wrapping::None).color(paint(color));
    let label = container(label).padding([0.0, PADDING]).width(width).clip(true);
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
    button(content).padding(0).height(HEIGHT).style(move |_, status| {
        let background = match status {
            _ if selected => Some(colors.selected),
            button::Status::Hovered | button::Status::Pressed => Some(colors.hovered),
            _ => None,
        };
        button::Style {
            background: background.map(|color| Background::Color(paint(color))),
            text_color: paint(colors.text),
            border: Border::default().rounded(RADIUS),
            ..button::Style::default()
        }
    })
}

fn paint(color: Color) -> iced::Color {
    iced::Color::from_rgba(color.red, color.green, color.blue, color.opacity)
}

/// Returns the width of a text in the bar.
fn measure(content: &str) -> f32 {
    Paragraph::with_text(core_text::Text {
        content,
        bounds: Size::INFINITE,
        size: Pixels(TEXT_SIZE),
        line_height: LineHeight::default(),
        font: Font::with_name(FONT),
        align_x: core_text::Alignment::Left,
        align_y: iced::alignment::Vertical::Top,
        shaping: Shaping::Advanced,
        wrapping: core_text::Wrapping::None,
    })
    .min_width()
}
