//! The backend of Jamb for `xdg-desktop-portal`. It shares a screen or a window with an app.
//!
//! The session bus starts the program at the first request of an app. The user chooses the screen or the window, and
//! then a stream of PipeWire has the pictures.

mod buffer;
mod capture;
mod cast;
mod dialog;
mod service;
mod source;

use std::collections::{HashMap, VecDeque};

use anyhow::{Context, Result};
use iced::futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use iced::keyboard::{self, Key, key::Named};
use iced::widget::operation::{self, AbsoluteOffset};
use iced::window::settings::PlatformSpecific;
use iced::{Element, Event, Task, Theme, event, theme, window};
use jamb_apps::{App, Languages};
use jamb_control::{SHARE, State};
use jamb_look::{Colors, colors};
use jamb_widgets::paint;
use zbus::Connection;

use crate::cast::{Cast, Report};
use crate::dialog::{Action, Dialog};
use crate::service::{Answer, Call, Question};
use crate::source::Source;

struct Portal {
    bus: Connection,
    state: State,
    apps: Vec<App>,
    /// The questions that wait until the open one has its answer.
    waiting: VecDeque<Question>,
    open: Option<Open>,
    shares: HashMap<String, Share>,
    /// Receives the reports of all streams.
    reports: UnboundedSender<Message>,
}

/// The question on the screen.
struct Open {
    window: window::Id,
    question: Question,
    dialog: Dialog,
}

/// A session with a stream.
struct Share {
    /// The stream ends together with this value.
    _cast: Cast,
    /// The answer to the app, which needs the number of the stream.
    pending: Option<Pending>,
}

struct Pending {
    question: Question,
    source: Source,
    lasts: bool,
}

#[derive(Debug)]
pub enum Message {
    State(State),
    /// The compositor has ended.
    Stop,
    Call(Call),
    Report(String, Report),
    /// The user has done something in a window.
    Act(window::Id, Action),
    Nothing,
}

fn main() -> Result<()> {
    let (_, states) = jamb_control::connect().context("Could not connect to the compositor")?;
    let (calls, received) = unbounded();
    let bus = zbus::block_on(service::serve(calls))
        .context("Could not offer the portal on the session bus")?;
    let states = jamb_widgets::listen(states, |state| state.map_or(Message::Stop, Message::State));
    let parts = jamb_widgets::once((bus, states, received));
    let start = move || {
        let (bus, states, received) = parts();
        Portal::new(bus, states, received)
    };
    iced::daemon(start, Portal::update, Portal::view)
        .settings(jamb_widgets::settings_with_icons("jamb-portal"))
        .title(|_: &Portal, _| "Share".to_owned())
        .style(Portal::style)
        .subscription(|_| event::listen_with(listen))
        .run()?;
    Ok(())
}

fn listen(event: Event, _status: event::Status, window: window::Id) -> Option<Message> {
    let action = match event {
        // The compositor closes the window when the user points beside it, and when the session locks.
        Event::Window(window::Event::CloseRequested) => Action::Cancel,
        Event::Keyboard(keyboard::Event::KeyPressed { key, .. }) => match key.as_ref() {
            Key::Named(Named::ArrowDown) => Action::Step(1),
            Key::Named(Named::ArrowUp) => Action::Step(-1),
            Key::Named(Named::Space) => Action::Remember,
            Key::Named(Named::Enter) => Action::Share,
            Key::Named(Named::Escape) => Action::Cancel,
            _ => return None,
        },
        _ => return None,
    };
    Some(Message::Act(window, action))
}

impl Portal {
    fn new(
        bus: Connection,
        states: UnboundedReceiver<Message>,
        calls: UnboundedReceiver<Call>,
    ) -> (Self, Task<Message>) {
        let (reports, reported) = unbounded();
        let portal = Self {
            bus,
            state: State::default(),
            apps: Vec::new(),
            waiting: VecDeque::new(),
            open: None,
            shares: HashMap::new(),
            reports,
        };
        let calls = Task::run(calls, Message::Call);
        (portal, Task::batch([Task::stream(states), Task::stream(reported), calls]))
    }

    fn colors(&self) -> Colors {
        colors(self.state.scheme)
    }

    fn style(&self, _theme: &Theme) -> theme::Style {
        let colors = self.colors();
        theme::Style { background_color: paint(colors.surface), text_color: paint(colors.text) }
    }

    fn view(&self, window: window::Id) -> Element<'_, Message> {
        let open = self.open.as_ref().filter(|open| open.window == window);
        open.map_or_else(
            || iced::widget::space().into(),
            |open| open.dialog.view(self.colors()).map(move |action| Message::Act(window, action)),
        )
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::State(state) => return self.follow(state),
            Message::Stop => return iced::exit(),
            Message::Call(Call::Ask(question)) => {
                self.waiting.push_back(question);
                return self.ask_next();
            }
            Message::Call(Call::End { session }) => return self.end(&session),
            Message::Report(session, Report::Started(stream)) => {
                if let Some(share) = self.shares.get_mut(&session)
                    && let Some(Pending { question, source, lasts }) = share.pending.take()
                {
                    answer(question, Answer::Shared { source, stream, lasts });
                }
            }
            Message::Report(session, Report::Ended(reason)) => {
                return self.follow_end(session, reason);
            }
            Message::Act(window, action) => {
                if self.open.as_ref().is_some_and(|open| open.window == window) {
                    return self.act(action);
                }
            }
            Message::Nothing => {}
        }
        Task::none()
    }

    fn follow(&mut self, state: State) -> Task<Message> {
        // The first request can come before the first state.
        let is_first = self.state.outputs.is_empty();
        self.state = state;
        let Some(open) = &mut self.open else {
            return if is_first { self.ask_next() } else { Task::none() };
        };
        let size = open.dialog.size();
        open.dialog.follow(&self.state, &self.apps);
        let new = open.dialog.size();
        if new == size { Task::none() } else { window::resize(open.window, new) }
    }

    /// Answers the next request with an earlier permission, or opens its question.
    fn ask_next(&mut self) -> Task<Message> {
        while self.open.is_none() && !self.state.outputs.is_empty() {
            let Some(question) = self.waiting.pop_front() else {
                break;
            };
            let present = source::all(&self.state, question.wish.kinds);
            let earlier = question.wish.earlier.as_ref();
            if let Some(source) = earlier.and_then(|data| source::recall(data, &present)) {
                self.share(question, source, true);
                continue;
            }
            // The user can have installed an app since the last question.
            self.apps = jamb_apps::load(&Languages::of_user());
            let wish = &question.wish;
            let (kinds, can_last) = (wish.kinds, wish.can_last());
            let dialog = Dialog::new(&question.app_id, kinds, can_last, &self.state, &self.apps);
            let (window, open) = window::open(window::Settings {
                size: dialog.size(),
                decorations: false,
                exit_on_close_request: false,
                platform_specific: PlatformSpecific {
                    application_id: SHARE.into(),
                    ..PlatformSpecific::default()
                },
                ..window::Settings::default()
            });
            self.open = Some(Open { window, question, dialog });
            return open.map(|_| Message::Nothing);
        }
        Task::none()
    }

    fn act(&mut self, action: Action) -> Task<Message> {
        let Some(open) = &mut self.open else {
            return Task::none();
        };
        match action {
            Action::Choose(index) => {
                open.dialog.choose(index);
                Task::none()
            }
            Action::Scroll(offset) => {
                open.dialog.offset = offset;
                Task::none()
            }
            Action::Step(by) => {
                open.dialog.step(by);
                let offset = AbsoluteOffset { x: 0.0, y: open.dialog.offset };
                operation::scroll_to(dialog::LIST, offset)
            }
            Action::Remember => {
                if let Some(remember) = &mut open.dialog.remember {
                    *remember = !*remember;
                }
                Task::none()
            }
            Action::Share => {
                let Some(source) = open.dialog.chosen().cloned() else {
                    return Task::none();
                };
                let lasts = open.dialog.remember == Some(true);
                let (question, close) = self.close();
                if let Some(question) = question {
                    self.share(question, source, lasts);
                }
                Task::batch([close, self.ask_next()])
            }
            Action::Cancel => self.refuse(),
        }
    }

    /// Closes the window, and returns its question.
    fn close(&mut self) -> (Option<Question>, Task<Message>) {
        let open = self.open.take();
        open.map_or_else(
            || (None, Task::none()),
            |open| (Some(open.question), window::close(open.window)),
        )
    }

    fn refuse(&mut self) -> Task<Message> {
        let (question, close) = self.close();
        if let Some(question) = question {
            answer(question, Answer::Refused);
        }
        Task::batch([close, self.ask_next()])
    }

    fn share(&mut self, question: Question, source: Source, lasts: bool) {
        let session = question.session.clone();
        let (reports, name) = (self.reports.clone(), session.clone());
        let cast = cast::start(source.clone(), question.wish.cursor, move |report| {
            // Without a receiver, the program is about to end.
            let _ = reports.unbounded_send(Message::Report(name.clone(), report));
        });
        let pending = Some(Pending { question, source, lasts });
        self.shares.insert(session, Share { _cast: cast, pending });
    }

    /// Ends a session because the app wants it.
    fn end(&mut self, session: &str) -> Task<Message> {
        self.waiting.retain(|question| question.session != session);
        self.shares.remove(session);
        if self.open.as_ref().is_some_and(|open| open.question.session == session) {
            let (_, close) = self.close();
            return Task::batch([close, self.ask_next()]);
        }
        Task::none()
    }

    /// Reports to the app that its stream has ended here, for example because the window is closed.
    fn follow_end(&mut self, session: String, reason: Option<String>) -> Task<Message> {
        if let Some(reason) = reason {
            eprintln!("The share has ended: {reason}");
        }
        let Some(share) = self.shares.remove(&session) else {
            return Task::none();
        };
        if let Some(pending) = share.pending {
            answer(pending.question, Answer::Failed);
        }
        let closed = service::close(self.bus.clone(), session);
        Task::perform(closed, |result| {
            if let Err(error) = result {
                eprintln!("Could not end the session: {error}");
            }
            Message::Nothing
        })
    }
}

/// Sends an answer. An app that does not wait any more gets nothing.
fn answer(question: Question, answer: Answer) {
    let _ = question.answer.send(answer);
}
