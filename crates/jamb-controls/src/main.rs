//! The panels of Jamb below the icons of the bar. The compositor starts this program with the name of a panel, and it ends
//! with the panel.

mod bluetooth;
mod change;
mod network;
mod power;
mod question;
mod row;
mod skeleton;
mod sound;
mod view;

use std::pin::Pin;
use std::sync::mpsc::{Sender as Changes, channel};
use std::time::Duration;
use std::{env, thread};

use anyhow::{Context, Result};
use futures::channel::mpsc::{self, UnboundedSender};
use futures::channel::oneshot;
use futures::stream::{self, Stream, StreamExt};
use futures::{FutureExt, select_biased};
use iced::keyboard::{self, Key, key::Named};
use iced::widget::operation::{self, AbsoluteOffset};
use iced::window::settings::PlatformSpecific;
use iced::{Element, Event, Size, Task, Theme, event, theme, window};
use jamb_control::{Command, Panel, Scheme, Sender, State};
use jamb_look::{Colors, PANEL_WIDTH, colors};
use jamb_sound::{Node, Sound};
use jamb_status::battery::{self, Battery};
use jamb_status::bluetooth::{Bluetooth, Device};
use jamb_status::light;
use jamb_status::networks::{self, Networks};
use jamb_status::pair::{self, Request};
use jamb_status::power::Power;
use jamb_widgets::{keep_places, paint};

use crate::change::{Change, Report};
use crate::network::{Field, Outcome};
use crate::question::{About, Question};
use crate::row::{End, Row, Shape, Target};

/// The time in which the services answer before the window appears. After it, the window has gray shapes until the answer.
const PATIENCE: Duration = Duration::from_millis(300);

/// The time in which a search finds the first network.
const SEARCH: Duration = Duration::from_secs(10);

/// The change of a level with a key, in percent.
const STEP: u8 = 5;

#[derive(Debug)]
struct Controls {
    panel: Panel,
    sender: Sender,
    changes: Changes<Change>,
    state: State,
    /// The messages of a thread with a change of the network.
    reports: UnboundedSender<Message>,
    sound: Option<Sound>,
    facts: power::Facts,
    networks: Option<Networks>,
    field: Option<Field>,
    search: network::Search,
    bluetooth: Option<Bluetooth>,
    work: bluetooth::Work,
    rows: Vec<Row>,
    /// The kinds of the last rows, for the shapes in their places.
    kinds: String,
    /// The levels that the user has just changed. The services report them a moment later.
    held: Vec<(Target, u8)>,
    selected: Option<Target>,
    /// The position of the visible part of the rows.
    offset: f32,
    question: Option<Question>,
    error: Option<String>,
}

#[derive(Clone, Debug)]
enum Message {
    State(State),
    /// The compositor has ended.
    End,
    Sound(Sound),
    Battery(Option<Battery>),
    Power(Power),
    Networks(Networks),
    Bluetooth(Bluetooth),
    Report(Report),
    /// The search for networks had enough time.
    Searched,
    /// A change of the network has ended.
    Outcome(Outcome),
    /// A change of Bluetooth has ended.
    Linked(bluetooth::Outcome),
    /// A new device has a question.
    Pairing(Box<Device>, Request),
    Press(Press),
    /// The user has clicked a row.
    Click(Target),
    /// The user has clicked beside the line of a level.
    Select(Target),
    /// The user wants to remove the network or the device of a row.
    Remove(Target),
    Level(Target, u8),
    Scroll(f32),
    Cancel,
    Confirm,
    Password(String),
    ShowPassword,
    /// The user has typed the password.
    Join,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Press {
    Step(isize),
    /// The arrow keys to the left and to the right.
    Side(isize),
    Tab,
    Accept,
    Delete,
    Close,
}

type Messages = Pin<Box<dyn Stream<Item = Message> + Send>>;

fn main() -> Result<()> {
    let name = env::args().nth(1).unwrap_or_default();
    let panel = Panel::from_name(&name).filter(|panel| *panel != Panel::Clock);
    let panel = panel.with_context(|| format!("The panel `{name}` does not exist"))?;
    let (sender, mut states) =
        jamb_control::connect().context("Could not connect to the compositor")?;
    let state = states.next().context("The compositor sent no state")??;
    if !is_open(panel, &state) {
        // The user has closed the panel already.
        return Ok(());
    }
    let states = jamb_widgets::listen(states, |state| state.map_or(Message::End, Message::State));
    let (changes, receiver) = channel();
    let (reports, reported) = mpsc::unbounded();
    let sent = reports.clone();
    let worker = thread::spawn(move || {
        change::run(&receiver, |report| _ = sent.unbounded_send(Message::Report(report)));
    });

    let mut controls = Controls::new(panel, sender, changes, reports, state);
    let sources = [states.boxed(), reported.boxed(), sources(panel)];
    let mut messages: Messages = stream::select_all(sources).boxed();
    zbus::block_on(controls.read(&mut messages));
    let size = controls.size();
    let start = jamb_widgets::once((controls, messages));
    let boot = move || {
        let (controls, messages) = start();
        (controls, Task::stream(messages))
    };
    let program = iced::application(boot, Controls::update, Controls::view)
        .settings(jamb_widgets::settings_with_icons("jamb-controls"))
        .window(window::Settings {
            size,
            decorations: false,
            platform_specific: PlatformSpecific {
                application_id: panel.app_id().into(),
                ..PlatformSpecific::default()
            },
            ..window::Settings::default()
        })
        .title(Controls::title)
        .style(Controls::style)
        .subscription(|_| event::listen_with(shortcut));
    jamb_widgets::end(program.run())?;
    // A question for a password closes the panel, and logind forgets a request without its program.
    let _ = worker.join();
    Ok(())
}

fn is_open(panel: Panel, state: &State) -> bool {
    state.panel.as_ref().is_some_and(|open| open.panel == panel)
}

/// Returns the services that a panel shows.
fn sources(panel: Panel) -> Messages {
    match panel {
        Panel::Clock => stream::empty().boxed(),
        Panel::Network => networks::watch().map(Message::Networks).boxed(),
        Panel::Bluetooth => jamb_status::bluetooth::watch().map(Message::Bluetooth).boxed(),
        Panel::Sound => jamb_sound::watch().map(Message::Sound).boxed(),
        Panel::Power => {
            let power = jamb_status::power::watch().map(Message::Power);
            stream::select(battery::watch().map(Message::Battery), power).boxed()
        }
    }
}

/// Reads the keys. A list uses the same ones as the launcher.
fn shortcut(event: Event, status: event::Status, _window: window::Id) -> Option<Message> {
    let Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) = event else {
        return None;
    };
    // The password field uses all other keys that it accepts.
    if status == event::Status::Captured && key != Key::Named(Named::Escape) {
        return None;
    }
    let press = match key.as_ref() {
        Key::Named(Named::ArrowDown) => Press::Step(1),
        Key::Named(Named::ArrowUp) => Press::Step(-1),
        Key::Named(Named::ArrowRight) => Press::Side(1),
        Key::Named(Named::ArrowLeft) => Press::Side(-1),
        Key::Named(Named::Tab) => Press::Tab,
        Key::Named(Named::Enter | Named::Space) => Press::Accept,
        Key::Named(Named::Delete) => Press::Delete,
        Key::Named(Named::Escape) => Press::Close,
        Key::Character("n") if modifiers.control() => Press::Step(1),
        Key::Character("p") if modifiers.control() => Press::Step(-1),
        _ => return None,
    };
    Some(Message::Press(press))
}

async fn wait(time: Duration) {
    let (sender, receiver) = oneshot::channel();
    thread::spawn(move || {
        thread::sleep(time);
        let _ = sender.send(());
    });
    let _ = receiver.await;
}

impl Controls {
    fn new(
        panel: Panel,
        sender: Sender,
        changes: Changes<Change>,
        reports: UnboundedSender<Message>,
        state: State,
    ) -> Self {
        let mut controls = Self {
            panel,
            sender,
            changes,
            state,
            reports,
            sound: None,
            facts: power::Facts::default(),
            networks: None,
            field: None,
            search: network::Search::default(),
            bluetooth: None,
            work: bluetooth::Work::default(),
            rows: Vec::new(),
            kinds: skeleton::read(panel),
            held: Vec::new(),
            selected: None,
            offset: 0.0,
            question: None,
            error: None,
        };
        if panel == Panel::Power {
            controls.facts.light = light::read();
            controls.facts.battery = battery::read();
        }
        controls.read_rows();
        controls
    }

    /// Reads the first answer of each service, so that the window has its final size from the start.
    async fn read(&mut self, messages: &mut Messages) {
        let mut late = Box::pin(wait(PATIENCE).fuse());
        while !self.is_complete() {
            let message = select_biased! {
                message = messages.next().fuse() => message,
                () = late => None,
            };
            let Some(message) = message else {
                return;
            };
            let _ = self.update(message);
        }
    }

    const fn is_complete(&self) -> bool {
        match self.panel {
            Panel::Clock => true,
            Panel::Network => self.networks.is_some(),
            Panel::Bluetooth => self.bluetooth.is_some(),
            Panel::Sound => self.sound.is_some(),
            Panel::Power => self.facts.power.is_some(),
        }
    }

    fn title(&self) -> String {
        match self.panel {
            Panel::Clock => "Notifications",
            Panel::Network => "Network",
            Panel::Bluetooth => "Bluetooth",
            Panel::Sound => "Sound",
            Panel::Power => "Power",
        }
        .into()
    }

    fn colors(&self) -> Colors {
        colors(self.state.scheme)
    }

    fn style(&self, _theme: &Theme) -> theme::Style {
        let colors = self.colors();
        theme::Style { background_color: paint(colors.surface), text_color: paint(colors.text) }
    }

    fn size(&self) -> Size {
        let error = self.error.as_deref().map_or(0.0, view::error_height);
        let content = match &self.question {
            Some(question) => view::question_height(question, self.state.windows.len()),
            None => view::rows_height(&self.rows),
        };
        Size::new(PANEL_WIDTH, content + error)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        let size = self.size();
        let task = self.handle(message);
        let new = self.size();
        if new == size {
            return task;
        }
        let resize = window::latest().and_then(move |id| window::resize(id, new));
        Task::batch([task, resize])
    }

    fn handle(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::State(state) => {
                if !is_open(self.panel, &state) {
                    return iced::exit();
                }
                if state.level != self.state.level {
                    // A key has changed the brightness.
                    self.facts.light = light::read();
                }
                self.state = state;
            }
            Message::End => return iced::exit(),
            Message::Sound(mut sound) => {
                if let Some(old) = &self.sound {
                    let is_same = |one: &Node, other: &Node| one.id == other.id;
                    keep_places(&old.outputs, &mut sound.outputs, is_same);
                    keep_places(&old.inputs, &mut sound.inputs, is_same);
                    keep_places(&old.apps, &mut sound.apps, is_same);
                }
                self.sound = Some(sound);
            }
            Message::Battery(battery) => self.facts.battery = battery,
            Message::Power(power) => self.facts.power = Some(power),
            Message::Networks(mut networks) => {
                self.search.gone = network::keep_places(self.networks.as_ref(), &mut networks);
                let was_empty = self.networks.as_ref().is_some_and(network::is_empty);
                let is_empty = network::is_empty(&networks);
                if is_empty && !was_empty {
                    self.search.is_over = false;
                    self.wait_for_search();
                }
                self.networks = Some(networks);
            }
            Message::Bluetooth(mut bluetooth) => {
                self.work.gone = bluetooth::keep_places(self.bluetooth.as_ref(), &mut bluetooth);
                self.bluetooth = Some(bluetooth);
            }
            Message::Searched => self.search.is_over = true,
            Message::Linked(outcome) => self.end_link(outcome),
            Message::Pairing(device, request) => self.answer(device, request),
            Message::Report(Report::Failed(error)) => self.error = Some(error),
            Message::Report(Report::Settled) => {
                self.held.clear();
                self.facts.light = light::read();
            }
            Message::Outcome(outcome) => {
                let task = self.end_change(outcome);
                self.read_rows();
                return task;
            }
            Message::Press(press) => {
                let task = self.press(press);
                self.read_rows();
                return task;
            }
            Message::Click(target) => {
                self.selected = None;
                let task = self.run(target);
                self.read_rows();
                return task;
            }
            Message::Select(target) => self.selected = Some(target),
            Message::Remove(target) => self.ask_removal(target),
            Message::Level(target, percent) => {
                self.selected = None;
                self.set_level(target, percent);
            }
            Message::Scroll(offset) => self.offset = offset,
            Message::Cancel => self.cancel(),
            Message::Confirm => return self.confirm(),
            Message::Password(password) => {
                if let Some(field) = &mut self.field {
                    field.password = password;
                    field.problem = None;
                }
            }
            Message::ShowPassword => {
                if let Some(field) = &mut self.field {
                    field.is_shown = !field.is_shown;
                }
                self.read_rows();
                return operation::focus(view::FIELD);
            }
            Message::Join => self.join(),
        }
        self.read_rows();
        Task::none()
    }

    fn read_rows(&mut self) {
        self.rows = match self.panel {
            Panel::Clock => Vec::new(),
            Panel::Network => match &self.networks {
                Some(networks) => network::rows(networks, self.field.as_ref(), &self.search),
                None => skeleton::rows(&self.kinds),
            },
            Panel::Bluetooth => match &self.bluetooth {
                Some(bluetooth) => bluetooth::rows(bluetooth, &self.work),
                None => skeleton::rows(&self.kinds),
            },
            Panel::Sound => match &self.sound {
                Some(sound) => sound::rows(sound),
                None => skeleton::rows(&self.kinds),
            },
            Panel::Power => power::rows(&self.facts, &self.state, &self.kinds),
        };
        self.remember_rows();
        for row in &mut self.rows {
            let held = self.held.iter().find(|(target, _)| Some(*target) == row.target);
            if let (Shape::Level { level, .. }, Some((_, percent))) = (&mut row.shape, held) {
                level.percent = *percent;
            }
        }
    }

    /// Keeps the kinds of the rows for the next time. A search or an open field has rows that the next time does not have.
    fn remember_rows(&mut self) {
        let is_usual = self.is_complete()
            && !self.has_open_field()
            && !self.work.searches
            && !self.networks.as_ref().is_some_and(network::is_empty);
        if !is_usual {
            return;
        }
        let kinds = match (self.panel, &self.facts.power) {
            (Panel::Power, Some(power)) => skeleton::kinds(&power::modes(power)),
            _ => skeleton::kinds(&self.rows),
        };
        if kinds != self.kinds {
            if let Err(error) = skeleton::write(self.panel, &kinds) {
                eprintln!("Could not remember the rows: {error}");
            }
            self.kinds = kinds;
        }
    }

    fn wait_for_search(&self) {
        let reports = self.reports.clone();
        thread::spawn(move || {
            thread::sleep(SEARCH);
            let _ = reports.unbounded_send(Message::Searched);
        });
    }

    fn press(&mut self, press: Press) -> Task<Message> {
        if let Some(question) = &mut self.question {
            match press {
                Press::Step(_) | Press::Side(_) | Press::Tab => question.step(),
                Press::Accept if question.is_on_button => return self.confirm(),
                Press::Accept | Press::Close => self.cancel(),
                Press::Delete => {}
            }
            return Task::none();
        }
        match press {
            Press::Step(by) => return self.step(by),
            Press::Tab => return self.step(1),
            Press::Side(by) => {
                if let Some(target) = self.selected
                    && let Some(level) = self.level(target)
                {
                    self.set_level(target, next(level, by));
                }
            }
            Press::Accept => {
                if let Some(target) = self.selected {
                    return self.run(target);
                }
            }
            Press::Delete => {
                if let Some(target) = self.selected {
                    self.ask_removal(target);
                }
            }
            // The first Escape closes only the field.
            Press::Close if self.has_open_field() => self.field = None,
            Press::Close => return iced::exit(),
        }
        Task::none()
    }

    fn step(&mut self, by: isize) -> Task<Message> {
        if self.has_open_field() {
            self.field = None;
            self.read_rows();
        }
        self.selected = row::step(&self.rows, self.selected, by);
        let Some(target) = self.selected else {
            return Task::none();
        };
        self.offset = row::reveal(&self.rows, target, self.offset);
        operation::scroll_to(view::ROWS, AbsoluteOffset { x: 0.0, y: self.offset })
    }

    fn level(&self, target: Target) -> Option<u8> {
        let row = self.rows.iter().find(|row| row.target == Some(target))?;
        match &row.shape {
            Shape::Level { level, .. } => Some(level.percent),
            _ => None,
        }
    }

    fn set_level(&mut self, target: Target, percent: u8) {
        self.error = None;
        match target {
            Target::Volume(id) => {
                self.change(Change::Sound(jamb_sound::Change::Volume(id, percent)));
                if percent > 0 && self.is_muted(id) {
                    self.change(Change::Sound(jamb_sound::Change::Mute(id, false)));
                }
            }
            Target::Brightness => self.change(Change::Brightness(percent)),
            _ => return,
        }
        self.held.retain(|(other, _)| *other != target);
        self.held.push((target, percent));
    }

    fn is_muted(&self, id: u32) -> bool {
        let sound = self.sound.iter();
        let mut nodes = sound.flat_map(|it| [&it.outputs, &it.inputs, &it.apps]).flatten();
        nodes.any(|node| node.id == id && node.muted)
    }

    fn change(&mut self, change: Change) {
        // The thread ends only with this program.
        let _ = self.changes.send(change);
    }

    fn send(&mut self, command: &Command) -> Task<Message> {
        if self.sender.send(command).is_err() { iced::exit() } else { Task::none() }
    }

    /// Runs the action of a row.
    fn run(&mut self, target: Target) -> Task<Message> {
        self.error = None;
        match target {
            Target::Volume(id) => {
                let muted = !self.is_muted(id);
                self.change(Change::Sound(jamb_sound::Change::Mute(id, muted)));
            }
            Target::Device(id) => self.change(Change::Sound(jamb_sound::Change::Default(id))),
            Target::Brightness => {}
            Target::Mode(mode) => self.change(Change::Mode(mode)),
            Target::Dark => {
                let scheme = match self.state.scheme {
                    Scheme::Light => Scheme::Dark,
                    Scheme::Dark => Scheme::Light,
                };
                return self.send(&Command::Scheme { scheme });
            }
            Target::Awake => {
                let awake = !self.state.awake;
                return self.send(&Command::Awake { awake });
            }
            Target::Lock => return self.send(&Command::Run { action: "lock".into() }),
            Target::Suspend => self.change(Change::Suspend),
            Target::End(end) => self.question = Some(Question::new(About::End(end))),
            Target::Wifi | Target::Point(_) | Target::Cable(_) | Target::Tunnel(_) => {
                return self.run_network(target);
            }
            Target::Bluetooth | Target::Peer(_) | Target::Search => self.run_bluetooth(target),
        }
        Task::none()
    }

    fn confirm(&mut self) -> Task<Message> {
        let Some(question) = self.question.take() else {
            return Task::none();
        };
        match question.about {
            About::End(End::LogOut) => {
                return self.send(&Command::Run { action: "log out".into() });
            }
            About::End(End::Restart) => self.change(Change::Restart),
            About::End(End::PowerOff) => self.change(Change::PowerOff),
            About::Network(point) => self.change_network(network::Change::Remove(point)),
            About::Device(device) => {
                let name = device.name.clone();
                self.change_bluetooth(None, &name, move || pair::remove(&device));
            }
            About::Compare { answer, .. } => _ = answer.unbounded_send(true),
            About::Type { .. } => {}
        }
        Task::none()
    }

    fn cancel(&mut self) {
        let about = self.question.take().map(|question| question.about);
        if let Some(About::Compare { device, .. } | About::Type { device, .. }) = about {
            self.stop(*device);
        }
    }

    /// Opens the question before the removal of a saved network or of a paired device.
    fn ask_removal(&mut self, target: Target) {
        let about = match target {
            Target::Point(id) => {
                let point = self.networks.as_ref().and_then(|it| network::point(it, id));
                let point = point.filter(|point| point.profile.is_some());
                point.map(|point| About::Network(Box::new(point.clone())))
            }
            Target::Peer(id) => {
                let device = self.device(id).filter(|device| device.is_paired);
                device.map(|device| About::Device(Box::new(device.clone())))
            }
            _ => None,
        };
        if let Some(about) = about {
            self.error = None;
            self.question = Some(Question::new(about));
        }
    }

    fn view(&self) -> Element<'_, Message> {
        let colors = self.colors();
        let windows = self.state.windows.len();
        let content = match &self.question {
            Some(question) => view::question(question, windows, colors),
            None => view::rows(&self.rows, self.selected, self.field.as_ref(), colors),
        };
        view::with_error(content, self.error.as_deref(), colors)
    }
}

/// Returns the next level in whole steps. The key for more does not lower a level above 100.
fn next(percent: u8, by: isize) -> u8 {
    if by > 0 {
        percent.max((percent / STEP + 1).saturating_mul(STEP).min(100))
    } else {
        percent.saturating_sub(1) / STEP * STEP
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_goes_to_the_next_whole_step() {
        for (percent, more, less) in
            [(0, 5, 0), (3, 5, 0), (45, 50, 40), (98, 100, 95), (130, 130, 125)]
        {
            assert_eq!((next(percent, 1), next(percent, -1)), (more, less));
        }
    }
}
