//! The lock screen of Jamb.
//!
//! The compositor starts this program and shows only its windows. After the right password, the program writes one line
//! to its standard output, which the compositor reads. All other messages go to the standard error.

mod password;
mod view;

use std::io::{self, Write};
use std::thread;
use std::time::Instant;

use anyhow::{Context, Result};
use iced::futures::channel::mpsc::UnboundedReceiver;
use iced::futures::channel::oneshot;
use iced::keyboard::{self, Key, key::Named};
use iced::widget::operation;
use iced::{Element, Event, Size, Subscription, Task, Theme, event, mouse, theme, window};
use jamb_control::{LOCK, State, UNLOCK};
use jamb_look::{Colors, colors};
use jamb_status::battery::{self, Battery};
use jamb_status::music::{self, Control, Music};
use jamb_status::network::{self, Network};
use jamb_widgets::outputs::Windows;
use jamb_widgets::{clock, paint};
use jiff::civil::DateTime;
use rustix::process::{DumpableBehavior, set_dumpable_behavior};

use crate::password::Refusal;

/// The name of the password field for the focus.
const FIELD: &str = "password";

struct Lock {
    windows: Windows,
    state: State,
    now: DateTime,
    battery: Option<Battery>,
    network: Network,
    music: Option<Music>,
    password: String,
    /// The start of the present check.
    check: Option<Instant>,
    /// The time of the last frame, for the motion during a check.
    frame: Instant,
    refusal: Option<Refusal>,
}

#[derive(Clone, Debug)]
enum Message {
    State(State),
    /// The compositor has ended, or it has closed a window.
    End,
    Minute,
    Battery(Option<Battery>),
    Network(Network),
    Music(Option<Music>),
    Control(Control),
    Focus,
    Password(String),
    Clear,
    Submit,
    Checked(Result<(), Refusal>),
    Frame(Instant),
    Nothing,
}

fn main() -> Result<()> {
    // No other program of the user can read the memory of this one, and a crash writes no file with it.
    set_dumpable_behavior(DumpableBehavior::NotDumpable)
        .context("Could not protect the memory of the lock screen")?;
    let (_, states) = jamb_control::connect().context("Could not connect to the compositor")?;
    let states = jamb_widgets::listen(states, |state| state.map_or(Message::End, Message::State));
    let states = jamb_widgets::once(states);
    iced::daemon(move || Lock::new(states()), Lock::update, Lock::view)
        .settings(jamb_widgets::settings_with_icons(LOCK))
        .title(|lock: &Lock, window| lock.windows.title(window))
        .style(Lock::style)
        .subscription(Lock::subscription)
        .run()?;
    Ok(())
}

impl Lock {
    fn new(states: UnboundedReceiver<Message>) -> (Self, Task<Message>) {
        let lock = Self {
            windows: Windows::new(LOCK, Size::new(1280.0, 720.0)).transparent(),
            state: State::default(),
            now: clock::now(),
            battery: battery::read(),
            network: Network::default(),
            music: None,
            password: String::new(),
            check: None,
            frame: Instant::now(),
            refusal: None,
        };
        let tasks = [
            Task::stream(states),
            Task::run(clock::minutes(), |()| Message::Minute),
            Task::run(battery::watch(), Message::Battery),
            Task::run(network::watch(), Message::Network),
            Task::run(music::watch(), Message::Music),
        ];
        (lock, Task::batch(tasks))
    }

    fn colors(&self) -> Colors {
        colors(self.state.scheme)
    }

    fn style(&self, _theme: &Theme) -> theme::Style {
        let colors = self.colors();
        // The compositor draws the background.
        theme::Style { background_color: iced::Color::TRANSPARENT, text_color: paint(colors.text) }
    }

    fn subscription(&self) -> Subscription<Message> {
        let frames = if self.check.is_some() {
            window::frames().map(Message::Frame)
        } else {
            Subscription::none()
        };
        let closed = window::close_requests().map(|_| Message::End);
        Subscription::batch([event::listen_with(input), closed, frames])
    }

    fn view(&self, _window: window::Id) -> Element<'_, Message> {
        view::screen(self, self.colors())
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::State(state) => {
                self.state = state;
                return self.windows.follow(&self.state).map(|_| Message::Focus);
            }
            Message::End => return iced::exit(),
            Message::Minute => self.now = clock::now(),
            Message::Battery(battery) => self.battery = battery,
            Message::Network(network) => self.network = network,
            Message::Music(music) => self.music = music,
            Message::Control(control) => {
                if let Some(music) = self.music.clone() {
                    let control = music::control(music, control);
                    return Task::perform(control, |_| Message::Nothing);
                }
            }
            Message::Focus => return operation::focus(FIELD),
            Message::Password(password) => {
                if self.check.is_none() {
                    self.password = password;
                    self.refusal = None;
                }
            }
            Message::Clear => {
                self.password.clear();
                self.refusal = None;
                return operation::focus(FIELD);
            }
            Message::Submit => return self.submit(),
            Message::Checked(result) => {
                self.check = None;
                match result {
                    Ok(()) => return unlock(),
                    Err(refusal) => self.refusal = Some(refusal),
                }
                return operation::focus(FIELD);
            }
            Message::Frame(frame) => self.frame = frame,
            Message::Nothing => {}
        }
        Task::none()
    }

    /// Checks the password in a thread, because a wrong one takes some seconds.
    fn submit(&mut self) -> Task<Message> {
        // Many people press Enter to wake the screen.
        if self.check.is_some() || self.password.is_empty() {
            return Task::none();
        }
        let password = std::mem::take(&mut self.password);
        self.refusal = None;
        self.frame = Instant::now();
        self.check = Some(self.frame);
        let (sender, receiver) = oneshot::channel();
        thread::spawn(move || sender.send(password::check(&password)));
        Task::perform(receiver, |result| {
            // A crash of the check is no right password.
            let failed = |_| Err(Refusal::Reason("The password could not be checked".into()));
            Message::Checked(result.unwrap_or_else(failed))
        })
    }
}

/// Tells the compositor to open the session. It closes the windows after their fade.
fn unlock() -> Task<Message> {
    let mut output = io::stdout();
    if writeln!(output, "{UNLOCK}").and_then(|()| output.flush()).is_err() {
        return iced::exit();
    }
    Task::none()
}

/// Keeps the focus in the password field, which a click beside it or Escape would remove.
#[expect(clippy::needless_pass_by_value, reason = "iced decides the form of this function")]
fn input(event: Event, _status: event::Status, _window: window::Id) -> Option<Message> {
    match event {
        Event::Keyboard(keyboard::Event::KeyPressed { key: Key::Named(Named::Escape), .. }) => {
            Some(Message::Clear)
        }
        Event::Mouse(mouse::Event::ButtonPressed(_) | mouse::Event::ButtonReleased(_)) => {
            Some(Message::Focus)
        }
        _ => None,
    }
}
