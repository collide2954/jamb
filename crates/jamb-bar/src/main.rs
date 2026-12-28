//! The bar of Jamb at the top of each screen.

mod model;

use anyhow::{Context, Result};
use iced::futures::channel::mpsc::UnboundedReceiver;
use iced::widget::text::Wrapping;
use iced::widget::{Space, button, column, container, mouse_area, responsive, row, space, text};
use iced::{Alignment, Element, Fill, Size, Task, Theme, theme, window};
use jamb_control::{BAR_HEIGHT, Command, Device, Level, Panel, Sender, State, Window};
use jamb_look::{Colors, SPACE, SPACE_INSIDE, TEXT_SIZE, colors};
use jamb_sound::Sound;
use jamb_status::battery::{self, Battery};
use jamb_status::bluetooth::{self, Bluetooth};
use jamb_status::network::{self, Network};
use jamb_widgets::outputs::Windows;
use jamb_widgets::{Icon, clock, cut, flat, icon, measure, paint, status};

/// The height of the bar above its line.
#[expect(clippy::cast_precision_loss, reason = "The height is a small number")]
const HEIGHT: f32 = BAR_HEIGHT as f32 - 1.0;

#[derive(Debug)]
struct Bar {
    sender: Sender,
    state: State,
    clock: String,
    /// The state of the network, or nothing without its service.
    network: Option<Network>,
    bluetooth: Bluetooth,
    sound: Sound,
    battery: Option<Battery>,
    bars: Windows,
}

#[derive(Clone, Debug)]
enum Message {
    State(State),
    /// The compositor has ended.
    End,
    Minute,
    Network(Network),
    Bluetooth(Bluetooth),
    Sound(Sound),
    Battery(Option<Battery>),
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
        let bar = Self {
            sender,
            state: State::default(),
            clock: model::time(clock::now()),
            network: None,
            bluetooth: Bluetooth::default(),
            sound: Sound::default(),
            battery: None,
            bars: Windows::new("jamb-bar", Size::new(1280.0, HEIGHT + 1.0)),
        };
        let minutes = Task::run(clock::minutes(), |()| Message::Minute);
        let network = Task::run(network::watch(), Message::Network);
        let bluetooth = Task::run(bluetooth::watch(), Message::Bluetooth);
        let sound = Task::run(jamb_sound::watch(), Message::Sound);
        let battery = Task::run(battery::watch(), Message::Battery);
        (bar, Task::batch([Task::stream(states), minutes, network, bluetooth, sound, battery]))
    }

    fn title(&self, bar: window::Id) -> String {
        self.bars.title(bar)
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
                self.bars.follow(&self.state).map(|_| Message::Opened)
            }
            Message::End => iced::exit(),
            Message::Minute => {
                self.clock = model::time(clock::now());
                Task::none()
            }
            Message::Network(network) => {
                self.network = Some(network);
                Task::none()
            }
            Message::Bluetooth(bluetooth) => {
                self.bluetooth = bluetooth;
                Task::none()
            }
            Message::Sound(sound) => {
                self.sound = sound;
                Task::none()
            }
            Message::Battery(battery) => {
                self.battery = battery;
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

    fn view(&self, bar: window::Id) -> Element<'_, Message> {
        let Some(output) = self.bars.output(bar) else {
            return space().into();
        };
        let colors = self.colors();
        let shown = model::shown(&self.state, output);
        let workspaces = model::workspaces(&self.state).into_iter().map(|workspace| {
            let command = Command::Show { output: output.to_owned(), workspace };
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
        let sharing = self.state.sharing.map(|_| stop_sharing(colors));
        let panels = row![
            self.network(output),
            self.bluetooth(output),
            self.sound(output),
            self.power(output),
            self.clock(output)
        ];
        let content = row![row(workspaces), Space::new().width(SPACE), names, sharing, panels]
            .height(HEIGHT)
            .align_y(Alignment::Center);
        let line =
            container(space()).width(Fill).height(1).style(move |_| paint(colors.line).into());
        column![content, line].into()
    }

    fn network(&self, output: &str) -> Option<Element<'_, Message>> {
        let shape = jamb_widgets::network(status::network(self.network?), self.colors().text);
        Some(self.panel(Panel::Network, output, shape))
    }

    fn bluetooth(&self, output: &str) -> Option<Element<'_, Message>> {
        let shape = icon(status::bluetooth(&self.bluetooth)?);
        Some(self.panel(Panel::Bluetooth, output, shape.into()))
    }

    /// The volume, as long as there is a device for the sound.
    fn sound(&self, output: &str) -> Option<Element<'_, Message>> {
        let node = self.sound.output()?;
        let level = Level { of: Device::Sound, percent: node.percent, muted: node.muted };
        Some(self.panel(Panel::Sound, output, icon(status::level(level)).into()))
    }

    /// The battery in percent, and a mark while the user keeps the screen on.
    fn power(&self, output: &str) -> Element<'_, Message> {
        let awake = self.state.awake.then(|| icon(Icon::Coffee));
        let battery = self.battery.map(|battery| {
            row![icon(status::battery(battery)), text(format!("{}%", battery.percent))]
                .spacing(SPACE_INSIDE)
                .align_y(Alignment::Center)
        });
        let power = self.battery.is_none().then(|| icon(Icon::Power));
        let content = row![awake, battery, power].spacing(SPACE).align_y(Alignment::Center);
        self.panel(Panel::Power, output, content.into())
    }

    /// The clock with the number of new notifications.
    fn clock(&self, output: &str) -> Element<'_, Message> {
        let unread = model::unread(&self.state);
        let new = (unread > 0).then(|| {
            row![icon(Icon::Bell), text(unread)].spacing(SPACE_INSIDE).align_y(Alignment::Center)
        });
        let content = row![new, text(&self.clock)].spacing(SPACE).align_y(Alignment::Center);
        self.panel(Panel::Clock, output, content.into())
    }

    /// An item that opens its panel with a click, or closes it.
    fn panel<'a>(
        &self,
        panel: Panel,
        output: &str,
        content: Element<'a, Message>,
    ) -> Element<'a, Message> {
        let command = Command::Panel { panel, output: output.to_owned() };
        let is_open = model::shows_panel(&self.state, panel, output);
        item(container(content).padding([0.0, SPACE]).into(), self.colors(), is_open)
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

/// The mark as long as an app sees a screen or a window. A click ends this for all apps.
fn stop_sharing<'a>(colors: Colors) -> Element<'a, Message> {
    let content = row![icon(Icon::ScreenShare), text("Stop sharing")];
    let content = content.spacing(SPACE_INSIDE).align_y(Alignment::Center);
    item(container(content).padding([0.0, SPACE]).into(), colors, false)
        .on_press(Message::Send(Command::StopSharing))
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
