//! The panels of Jamb below the icons of the bar. The compositor starts this program with the name of a panel, and it ends
//! with the panel.

mod change;
mod power;
mod row;
mod sound;
mod view;

use std::pin::Pin;
use std::sync::mpsc::{Sender as Changes, channel};
use std::time::Duration;
use std::{env, thread};

use anyhow::{Context, Result};
use futures::channel::{mpsc, oneshot};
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
use jamb_status::power::Power;
use jamb_widgets::paint;

use crate::change::{Change, Report};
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
    sound: Option<Sound>,
    facts: power::Facts,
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
    Report(Report),
    Press(Press),
    /// The user has clicked a row.
    Click(Target),
    Level(Target, u8),
    Scroll(f32),
    Cancel,
    Confirm,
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
    thread::spawn(move || {
        change::run(&receiver, |report| _ = reports.unbounded_send(Message::Report(report)));
    });

    let mut controls = Controls::new(panel, sender, changes, state);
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
        Panel::Sound => jamb_sound::watch().map(Message::Sound).boxed(),
        Panel::Power => {
            let power = jamb_status::power::watch().map(Message::Power);
            stream::select(battery::watch().map(Message::Battery), power).boxed()
        }
    }
}

/// Reads the keys. A list uses the same ones as the launcher.
fn shortcut(event: Event, _status: event::Status, _window: window::Id) -> Option<Message> {
    let Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) = event else {
        return None;
    };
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
    fn new(panel: Panel, sender: Sender, changes: Changes<Change>, state: State) -> Self {
        let mut controls = Self {
            panel,
            sender,
            changes,
            state,
            sound: None,
            facts: power::Facts::default(),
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
            Panel::Sound => self.sound.is_some(),
            Panel::Power => self.facts.power.is_some() && self.facts.battery.is_some(),
        }
    }

    fn title(&self) -> String {
        match self.panel {
            Panel::Clock => "Notifications",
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
            Message::Report(Report::Failed(error)) => self.error = Some(error),
            Message::Report(Report::Settled) => {
                self.held.clear();
                self.facts.light = light::read();
            }
            Message::Press(press) => return self.press(press),
            Message::Click(target) => {
                self.selected = None;
                return self.run(target);
            }
            Message::Level(target, percent) => {
                self.selected = None;
                self.set_level(target, percent);
            }
            Message::Scroll(offset) => self.offset = offset,
            Message::Cancel => self.question = None,
            Message::Confirm => return self.confirm(),
        }
        self.read_rows();
        Task::none()
    }

    fn read_rows(&mut self) {
        self.rows = match self.panel {
            Panel::Clock => Vec::new(),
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
                    self.read_rows();
                }
            }
            Press::Accept => {
                if let Some(target) = self.selected {
                    return self.run(target);
                }
            }
            Press::Close => return iced::exit(),
        }
        Task::none()
    }

    fn step(&mut self, by: isize) -> Task<Message> {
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
        }
        Task::none()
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
            None => view::rows(&self.rows, self.selected, colors),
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
