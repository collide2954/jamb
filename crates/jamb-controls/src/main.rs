//! The panels of Jamb below the icons of the bar. The compositor starts this program with the name of a panel, and it ends
//! with the panel.

mod change;
mod network;
mod power;
mod row;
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
use jamb_sound::Sound;
use jamb_status::battery::{self, Battery};
use jamb_status::light;
use jamb_status::networks::{self, Networks};
use jamb_status::power::Power;
use jamb_widgets::paint;

use crate::change::{Change, Report};
use crate::network::{Field, Outcome, Step};
use crate::power::Question;
use crate::row::{End, Row, Shape, Target};

/// The time in which the services answer before the window appears. A later answer changes the open window.
const PATIENCE: Duration = Duration::from_millis(300);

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
    rows: Vec<Row>,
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
    Report(Report),
    /// A change of the network has ended.
    Outcome(Outcome),
    Press(Press),
    /// The user has clicked a row.
    Click(Target),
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
    thread::spawn(move || {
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
    iced::application(boot, Controls::update, Controls::view)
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
        .subscription(|_| event::listen_with(shortcut))
        .run()?;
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
            rows: Vec::new(),
            held: Vec::new(),
            selected: None,
            offset: 0.0,
            question: None,
            error: None,
        };
        controls.facts.light = light::read();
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
            Panel::Sound => self.sound.is_some(),
            Panel::Power => self.facts.power.is_some() && self.facts.battery.is_some(),
        }
    }

    fn title(&self) -> String {
        match self.panel {
            Panel::Clock => "Notifications",
            Panel::Network => "Network",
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
            Some(_) => view::question_height(&power::consequence(self.state.windows.len())),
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
            Message::Sound(sound) => self.sound = Some(sound),
            Message::Battery(battery) => self.facts.battery = battery,
            Message::Power(power) => self.facts.power = Some(power),
            Message::Networks(mut networks) => {
                if let Some(old) = &self.networks {
                    network::keep_order(old, &mut networks);
                }
                self.networks = Some(networks);
            }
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
            Message::Level(target, percent) => {
                self.selected = None;
                self.set_level(target, percent);
            }
            Message::Scroll(offset) => self.offset = offset,
            Message::Cancel => self.question = None,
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
            Panel::Network => network::rows(self.networks.as_ref(), self.field.as_ref()),
            Panel::Sound => sound::rows(self.sound.as_ref()),
            Panel::Power => power::rows(&self.facts, &self.state),
        };
        for row in &mut self.rows {
            let held = self.held.iter().find(|(target, _)| Some(*target) == row.target);
            if let (Shape::Level { level, .. }, Some((_, percent))) = (&mut row.shape, held) {
                level.percent = *percent;
            }
        }
    }

    fn press(&mut self, press: Press) -> Task<Message> {
        if let Some(question) = &mut self.question {
            match press {
                Press::Step(_) | Press::Side(_) | Press::Tab => question.step(),
                Press::Accept if question.is_on_button => return self.confirm(),
                Press::Accept | Press::Close => self.question = None,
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
            Target::End(end) => self.question = Some(Question::new(end)),
            Target::Page
            | Target::Wifi
            | Target::Point(_)
            | Target::Cable(_)
            | Target::Tunnel(_) => return self.run_network(target),
        }
        Task::none()
    }

    fn has_open_field(&self) -> bool {
        self.field.as_ref().is_some_and(|field| !field.waits)
    }

    fn run_network(&mut self, target: Target) -> Task<Message> {
        let Some(networks) = &self.networks else {
            return Task::none();
        };
        let step = network::step(networks, target);
        let open = self.field.take_if(|field| !field.waits);
        match step {
            Step::Run(change) => self.change_network(change),
            // Another click on the same row closes the field.
            Step::Ask(id) if open.is_some_and(|field| field.id == id) => {}
            Step::Ask(id) => return self.ask(Field { id, ..Field::default() }),
            Step::Refuse(reason) => self.error = Some(reason.into()),
            Step::Browse(page) => {
                let program = vec!["xdg-open".into(), page];
                return self.send(&Command::Start { app: "network-login".into(), program });
            }
            Step::Nothing => {}
        }
        Task::none()
    }

    /// Opens the password field, and moves it into the visible part.
    fn ask(&mut self, field: Field) -> Task<Message> {
        self.field = Some(field);
        self.read_rows();
        self.offset = row::reveal_field(&self.rows, self.offset);
        let offset = AbsoluteOffset { x: 0.0, y: self.offset };
        Task::batch([operation::focus(view::FIELD), operation::scroll_to(view::ROWS, offset)])
    }

    /// Runs a change in a thread of its own, because it can take a minute and the user can end it before.
    fn change_network(&self, change: network::Change) {
        let reports = self.reports.clone();
        thread::spawn(move || {
            let _ = reports.unbounded_send(Message::Outcome(change.apply()));
        });
    }

    /// Connects with the password in the field.
    fn join(&mut self) {
        self.error = None;
        let (Some(networks), Some(field)) = (&self.networks, &mut self.field) else {
            return;
        };
        let Some(point) = network::point(networks, field.id) else {
            self.error = Some("The network is out of range".into());
            return;
        };
        field.problem = network::problem(point.security, &field.password).map(Into::into);
        if field.problem.is_none() {
            field.waits = true;
            let change =
                network::Change::Wifi(Box::new(point.clone()), Some(field.password.clone()));
            self.change_network(change);
        }
    }

    fn end_change(&mut self, outcome: Outcome) -> Task<Message> {
        let waiting = self.field.take_if(|field| field.waits && Some(field.id) == outcome.network);
        let Some(failure) = outcome.failure else {
            return Task::none();
        };
        match outcome.network {
            // A field of another network is open.
            Some(id) if failure.needs_password && self.field.is_none() => {
                let field = waiting.unwrap_or_default();
                self.ask(Field { id, problem: Some(failure.text), waits: false, ..field })
            }
            _ => {
                self.error = Some(format!("{}: {}", outcome.name, failure.text));
                Task::none()
            }
        }
    }

    fn confirm(&mut self) -> Task<Message> {
        let Some(question) = self.question.take() else {
            return Task::none();
        };
        match question.end {
            End::LogOut => return self.send(&Command::Run { action: "log out".into() }),
            End::Restart => self.change(Change::Restart),
            End::PowerOff => self.change(Change::PowerOff),
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, Message> {
        let colors = self.colors();
        let windows = self.state.windows.len();
        let content = match &self.question {
            Some(question) => view::question(question, power::consequence(windows), colors),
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
