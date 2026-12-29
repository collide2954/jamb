//! The notifications of Jamb and the panel of the clock.
//!
//! The program always runs. It shows a card for each new notification, the panel when the compositor opens it, and a
//! card with the volume or the brightness after a key.

mod month;
mod service;
mod store;
mod view;

use std::thread;
use std::time::Duration;

use anyhow::{Context, Result};
use iced::futures::channel::mpsc::{UnboundedReceiver, unbounded};
use iced::futures::channel::oneshot;
use iced::keyboard::{self, Key, key::Named};
use iced::widget::operation::{self, AbsoluteOffset};
use iced::window::settings::PlatformSpecific;
use iced::{Element, Event, Size, Task, Theme, event, theme, window};
use jamb_control::{CARD, Command, LEVEL, Level, OpenPanel, Panel, Sender, Sharing, State, Unread};
use jamb_look::{Colors, colors};
use jamb_widgets::clock::now;
use jamb_widgets::{keep_places, level, paint};
use jiff::ToSpan;
use jiff::civil::{Date, DateTime, Weekday};
use zbus::Connection;

use crate::service::Call;
use crate::store::{Reason, Signal, Store};
use crate::view::{Entry, WIDTH};

/// The time of a card on the screen.
const CARD_TIME: Duration = Duration::from_secs(5);

struct Notifications {
    sender: Sender,
    bus: Connection,
    state: State,
    store: Store,
    now: DateTime,
    cards: Vec<Card>,
    /// A program sees a screen, so no card opens.
    quiet: bool,
    list: Option<List>,
    /// The window with a level.
    level: Option<(window::Id, Level)>,
    /// The number of the last timer.
    timers: u64,
    /// The unread notifications that the compositor knows.
    reported: Option<Vec<Unread>>,
}

/// A window with a notification.
struct Card {
    window: window::Id,
    entry: Entry,
    /// The timer that ends the card. An older one has no effect.
    timer: u64,
}

/// The panel with the month and the notifications.
struct List {
    window: window::Id,
    place: OpenPanel,
    month: Date,
    first_weekday: Weekday,
    entries: Vec<Entry>,
    /// The notification that the keyboard has selected.
    selected: Option<u32>,
    /// The part of the list above its visible area.
    offset: f32,
}

#[derive(Clone, Debug)]
enum Message {
    State(State),
    /// The compositor has ended.
    End,
    Call(Call),
    Timer(u64),
    /// The pointer moved onto a card.
    Enter(u32),
    Leave(u32),
    /// A click on a notification, or on one of its buttons.
    Activate(u32, Option<String>),
    Dismiss(u32),
    Key(window::Id, Press),
    Clear,
    /// Shows a later or earlier month.
    Turn(i32),
    /// Shows the present month.
    Today,
    Scrolled(f32),
    Nothing,
}

/// A key of the panel.
#[derive(Clone, Copy, Debug)]
enum Press {
    Step(isize),
    Accept,
    Delete,
    Clear,
    Turn(i32),
    Close,
}

fn main() -> Result<()> {
    let (sender, states) =
        jamb_control::connect().context("Could not connect to the compositor")?;
    let (calls, received) = unbounded();
    let bus = zbus::block_on(service::serve(calls))
        .context("Could not offer the notification service on the session bus")?;
    let states = jamb_widgets::listen(states, |state| state.map_or(Message::End, Message::State));
    let parts = jamb_widgets::once((sender, bus, states, received));
    let start = move || {
        let (sender, bus, states, received) = parts();
        Notifications::new(sender, bus, states, received)
    };
    let program = iced::daemon(start, Notifications::update, Notifications::view)
        .settings(jamb_widgets::settings_with_icons("jamb-notifications"))
        .title(|_: &Notifications, _| "Notifications".to_owned())
        .style(Notifications::style)
        .subscription(|_| event::listen_with(shortcut));
    jamb_widgets::end(program.run())?;
    Ok(())
}

fn shortcut(event: Event, _status: event::Status, window: window::Id) -> Option<Message> {
    let Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) = event else {
        return None;
    };
    let press = match key.as_ref() {
        Key::Named(Named::ArrowDown) => Press::Step(1),
        Key::Named(Named::ArrowUp) => Press::Step(-1),
        Key::Named(Named::Enter) => Press::Accept,
        Key::Named(Named::Delete) if modifiers.shift() => Press::Clear,
        Key::Named(Named::Delete) => Press::Delete,
        Key::Named(Named::PageUp) => Press::Turn(-1),
        Key::Named(Named::PageDown) => Press::Turn(1),
        Key::Named(Named::Escape) => Press::Close,
        _ => return None,
    };
    Some(Message::Key(window, press))
}

/// Opens a window for a component that the compositor recognizes by its app ID.
fn open(app_id: &str, size: Size) -> (window::Id, Task<Message>) {
    let (id, open) = window::open(window::Settings {
        size,
        decorations: false,
        exit_on_close_request: false,
        platform_specific: PlatformSpecific {
            application_id: app_id.into(),
            ..PlatformSpecific::default()
        },
        ..window::Settings::default()
    });
    (id, open.map(|_| Message::Nothing))
}

impl Notifications {
    fn new(
        sender: Sender,
        bus: Connection,
        states: UnboundedReceiver<Message>,
        calls: UnboundedReceiver<Call>,
    ) -> (Self, Task<Message>) {
        let mut notifications = Self {
            sender,
            bus,
            state: State::default(),
            store: Store::default(),
            now: now(),
            cards: Vec::new(),
            quiet: false,
            list: None,
            level: None,
            timers: 0,
            reported: None,
        };
        // After a restart, the compositor has the number of the previous process.
        let report = notifications.report_unread();
        (
            notifications,
            Task::batch([Task::stream(states), Task::run(calls, Message::Call), report]),
        )
    }

    fn colors(&self) -> Colors {
        colors(self.state.scheme)
    }

    fn style(&self, _theme: &Theme) -> theme::Style {
        let colors = self.colors();
        theme::Style { background_color: paint(colors.surface), text_color: paint(colors.text) }
    }

    fn view(&self, window: window::Id) -> Element<'_, Message> {
        let colors = self.colors();
        if let Some(list) = self.list.as_ref().filter(|list| list.window == window) {
            return view::list(list, self.now, colors);
        }
        if let Some((_, level)) = self.level.filter(|(shown, _)| *shown == window) {
            return level::card(level, colors);
        }
        let card = self.cards.iter().find(|card| card.window == window);
        card.map_or_else(|| iced::widget::space().into(), |card| view::card(&card.entry, colors))
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::State(state) => {
                self.state = state;
                Task::batch([self.follow_level(), self.follow_panel(), self.follow_sharing()])
            }
            Message::End => iced::exit(),
            Message::Call(Call::Add { id, request }) => {
                self.now = now();
                let signals = self.store.add(id, request, self.now);
                let windows = self.follow_store(signals);
                Task::batch([windows, self.start_timer(id)])
            }
            Message::Call(Call::Close { id }) => {
                let signal = self.store.remove(id, Reason::Closed);
                self.follow_store(signal)
            }
            Message::Timer(timer) => {
                let ended = self.cards.iter().find(|card| card.timer == timer);
                let signal = ended.and_then(|card| self.store.end_card(card.entry.id));
                self.follow_store(signal)
            }
            Message::Enter(id) => {
                self.stop_timer(id);
                Task::none()
            }
            Message::Leave(id) => self.start_timer(id),
            Message::Activate(id, key) => self.activate(id, key.as_deref()),
            Message::Dismiss(id) => self.dismiss(id),
            Message::Clear => self.clear(),
            Message::Key(window, press) => {
                if self.list.as_ref().is_some_and(|list| list.window == window) {
                    self.press(press)
                } else {
                    Task::none()
                }
            }
            Message::Turn(months) => {
                self.turn(months);
                Task::none()
            }
            Message::Today => {
                self.now = now();
                if let Some(list) = &mut self.list {
                    list.month = self.now.date();
                }
                Task::none()
            }
            Message::Scrolled(offset) => {
                if let Some(list) = &mut self.list {
                    list.offset = offset;
                }
                self.report_unread()
            }
            Message::Nothing => Task::none(),
        }
    }

    fn press(&mut self, press: Press) -> Task<Message> {
        let selected = self.list.as_ref().and_then(|list| list.selected);
        match (press, selected) {
            (Press::Step(by), _) => self.step(by),
            (Press::Accept, Some(id)) => self.activate(id, None),
            (Press::Delete, Some(id)) => self.dismiss(id),
            (Press::Accept | Press::Delete, None) => Task::none(),
            (Press::Clear, _) => self.clear(),
            (Press::Turn(months), _) => {
                self.turn(months);
                Task::none()
            }
            (Press::Close, _) => self.close_panel(),
        }
    }

    fn turn(&mut self, months: i32) {
        if let Some(list) = &mut self.list {
            list.month = list.month.first_of_month().saturating_add(months.months());
        }
    }

    /// Selects the next or previous notification and scrolls to it.
    fn step(&mut self, by: isize) -> Task<Message> {
        let Some(list) = &mut self.list else {
            return Task::none();
        };
        let present = list.entries.iter().position(|entry| Some(entry.id) == list.selected);
        let end = list.entries.len().saturating_sub(1);
        let next = present.map_or(0, |index| index.saturating_add_signed(by).min(end));
        let Some(entry) = list.entries.get(next) else {
            return Task::none();
        };
        list.selected = Some(entry.id);
        list.offset = view::reveal(&list.entries, next, list.offset);
        let scroll = operation::scroll_to(view::ROWS, AbsoluteOffset { x: 0.0, y: list.offset });
        Task::batch([scroll, self.report_unread()])
    }

    /// Runs the action of a notification and shows the window of its app.
    fn activate(&mut self, id: u32, key: Option<&str>) -> Task<Message> {
        let app_id = self.store.get(id).map(|notification| notification.app_id.clone());
        let window = app_id.and_then(|app_id| window_of(&self.state, &app_id));
        let signals = self.store.activate(id, key);
        let next = match window {
            // This also closes the panel.
            Some(id) => self.send(&Command::Focus { id }),
            None => self.close_panel(),
        };
        Task::batch([self.follow_store(signals), next])
    }

    fn dismiss(&mut self, id: u32) -> Task<Message> {
        if let Some(list) = &mut self.list
            && list.selected == Some(id)
        {
            // The selection moves to the next row, or from the last row to the one above it.
            let index = list.entries.iter().position(|entry| entry.id == id).unwrap_or(0);
            let next = list
                .entries
                .get(index + 1)
                .or(index.checked_sub(1).and_then(|index| list.entries.get(index)));
            list.selected = next.map(|entry| entry.id);
        }
        let signal = self.store.remove(id, Reason::Dismissed);
        self.follow_store(signal)
    }

    fn clear(&mut self) -> Task<Message> {
        let signals = self.store.clear();
        self.follow_store(signals)
    }

    fn stop_timer(&mut self, id: u32) -> Option<u64> {
        self.timers += 1;
        let card = self.cards.iter_mut().find(|card| card.entry.id == id)?;
        card.timer = self.timers;
        Some(card.timer)
    }

    /// Gives a card its full time. A critical one stays until the user closes it.
    fn start_timer(&mut self, id: u32) -> Task<Message> {
        let critical = self.store.get(id).is_some_and(|notification| notification.critical);
        match self.stop_timer(id).filter(|_| !critical) {
            Some(timer) => Task::perform(wait(CARD_TIME), move |()| Message::Timer(timer)),
            None => Task::none(),
        }
    }

    fn send(&mut self, command: &Command) -> Task<Message> {
        if self.sender.send(command).is_err() { iced::exit() } else { Task::none() }
    }

    fn close_panel(&mut self) -> Task<Message> {
        // The command closes a panel that is open, and would open one that is closed.
        let Some(OpenPanel { panel, output }) = self.list.as_ref().map(|list| list.place.clone())
        else {
            return Task::none();
        };
        self.send(&Command::Panel { panel, output })
    }

    fn report_unread(&mut self) -> Task<Message> {
        if let Some(list) = &self.list {
            view::visible(&list.entries, list.offset).for_each(|id| self.store.see(id));
        }
        let apps = self.store.unread();
        if self.reported.as_ref() == Some(&apps) {
            return Task::none();
        }
        self.reported = Some(apps.clone());
        self.send(&Command::Unread { apps })
    }

    /// Opens or closes the panel as the compositor reports it.
    fn follow_panel(&mut self) -> Task<Message> {
        let place = self.state.panel.clone().filter(|open| open.panel == Panel::Clock);
        if self.list.as_ref().map(|list| &list.place) == place.as_ref() {
            return Task::none();
        }
        let close = self.list.take().map(|list| window::close(list.window));
        let signals = self.store.set_list_open(place.is_some());
        let open = place.map(|place| {
            self.now = now();
            let entries = self.entries();
            let size = Size::new(WIDTH, view::list_height(&entries));
            let (window, open) = open(Panel::Clock.app_id(), size);
            self.list = Some(List {
                window,
                place,
                month: self.now.date(),
                first_weekday: month::first_weekday(),
                entries,
                selected: None,
                offset: 0.0,
            });
            open
        });
        let windows = self.follow_store(signals);
        Task::batch(close.into_iter().chain(open).chain([windows]))
    }

    /// Hides the cards while a program sees a screen. A shared window never shows a card.
    fn follow_sharing(&mut self) -> Task<Message> {
        let quiet = self.state.sharing == Some(Sharing::Screen);
        if quiet == self.quiet {
            return Task::none();
        }
        self.quiet = quiet;
        let signals = self.store.set_quiet(quiet);
        self.follow_store(signals)
    }

    /// Shows the level that a key has changed. The lock screen does this itself.
    fn follow_level(&mut self) -> Task<Message> {
        let level = self.state.level.filter(|_| !self.state.locked);
        match (&mut self.level, level) {
            (Some((_, shown)), Some(level)) => *shown = level,
            (None, Some(level)) => {
                let (window, open) = open(LEVEL, level::SIZE);
                self.level = Some((window, level));
                return open;
            }
            (shown, None) => {
                if let Some((window, _)) = shown.take() {
                    return window::close(window);
                }
            }
        }
        Task::none()
    }

    fn entries(&self) -> Vec<Entry> {
        self.store.list().map(|other| Entry::new(other, self.now, view::ROW_LINES)).collect()
    }

    /// Tells the apps about the changes, and brings the windows up to date.
    fn follow_store(&mut self, signals: impl IntoIterator<Item = Signal>) -> Task<Message> {
        let signals: Vec<Signal> = signals.into_iter().collect();
        let mut tasks = Vec::new();
        if !signals.is_empty() {
            let send = service::send(self.bus.clone(), signals);
            tasks.push(Task::perform(send, |_| Message::Nothing));
        }
        let shown = self.store.cards().to_vec();
        let (kept, ended) =
            self.cards.drain(..).partition(|card: &Card| shown.contains(&card.entry.id));
        self.cards = kept;
        tasks.extend(ended.iter().map(|card: &Card| window::close(card.window)));
        for id in shown {
            let Some(notification) = self.store.get(id) else {
                continue;
            };
            let entry = Entry::new(notification, self.now, view::CARD_LINES);
            if let Some(card) = self.cards.iter_mut().find(|card| card.entry.id == id) {
                if card.entry.height.to_bits() != entry.height.to_bits() {
                    tasks.push(window::resize(card.window, Size::new(WIDTH, entry.height)));
                }
                card.entry = entry;
            } else {
                let (window, open) = open(CARD, Size::new(WIDTH, entry.height));
                self.cards.push(Card { window, entry, timer: 0 });
                tasks.push(open);
            }
        }
        let mut entries = self.entries();
        if let Some(list) = &mut self.list {
            // The newest one is the first only when the panel opens. Until then, it comes after the others.
            keep_places(&list.entries, &mut entries, |one, other| one.id == other.id);
        }
        if let Some(list) = &mut self.list
            && list.entries != entries
        {
            let height = view::list_height(&entries);
            if height.to_bits() != view::list_height(&list.entries).to_bits() {
                tasks.push(window::resize(list.window, Size::new(WIDTH, height)));
            }
            list.entries = entries;
            let listed = |id: &u32| list.entries.iter().any(|entry| entry.id == *id);
            list.selected = list.selected.filter(listed);
        }
        tasks.push(self.report_unread());
        Task::batch(tasks)
    }
}

/// Returns the window of an app that the user used last.
fn window_of(state: &State, app_id: &str) -> Option<u64> {
    let matches = |id: &&u64| {
        let window = state.windows.iter().find(|window| window.id == **id);
        window.is_some_and(|window| window.app_id.eq_ignore_ascii_case(app_id))
    };
    if app_id.is_empty() { None } else { state.recent.iter().find(matches).copied() }
}

async fn wait(time: Duration) {
    let (sender, receiver) = oneshot::channel();
    thread::spawn(move || {
        thread::sleep(time);
        let _ = sender.send(());
    });
    let _ = receiver.await;
}

#[cfg(test)]
mod tests {
    use jamb_control::Window;

    use super::*;

    #[test]
    fn a_notification_belongs_to_the_last_used_window_of_its_app() {
        let window = |id, app_id: &str| Window {
            id,
            workspace: 1,
            title: String::new(),
            app_id: app_id.into(),
            hidden: false,
            focused: false,
            handle: String::new(),
        };
        let state = State {
            windows: vec![window(1, "signal"), window(2, "signal"), window(3, "")],
            recent: vec![3, 2, 1],
            ..State::default()
        };
        assert_eq!(window_of(&state, "Signal"), Some(2));
        assert_eq!(window_of(&state, "org.gnome.Nautilus"), None);
        assert_eq!(window_of(&state, ""), None);
    }
}
