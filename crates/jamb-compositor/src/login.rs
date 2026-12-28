//! The connection to logind, the login service of systemd, and the service with which apps keep the screen on.
//!
//! logind waits with a suspend until the session is locked. A signal can come from any program on the system bus, so
//! this code accepts one only from the process that has the name of logind.

use std::collections::BTreeMap;
use std::env;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures::{Stream, StreamExt, future, stream};
use smithay::reexports::calloop::channel::Sender;
use zbus::connection::Builder;
use zbus::message::{self, Header};
use zbus::names::MemberName;
use zbus::{
    Connection, MatchRule, Message, MessageStream, OwnedFd, OwnedObjectPath, OwnedVariant,
    interface,
};

const LOGIN: &str = "org.freedesktop.login1";
const PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SESSION: &str = "org.freedesktop.login1.Session";
const BUS: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";
const SCREEN_SAVER: &str = "org.freedesktop.ScreenSaver";

/// The time in which a service has to answer.
const PATIENCE: Duration = Duration::from_secs(5);

/// The time until the next try after the end of a connection.
const PAUSE: Duration = Duration::from_secs(1);

/// The highest number of requests to keep the screen on.
const HOLDERS: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The computer sleeps as soon as the compositor has answered with [`Order::Hidden`].
    Sleep,
    Wake,
    Lock,
    Unlock,
    /// A program such as `systemd-inhibit --what=idle` keeps the session active.
    KeptBySystem(bool),
    /// An app keeps the screen on, for example during a call.
    KeptByApp(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Locked(bool),
    /// The screens show nothing of the session any more.
    Hidden,
    Suspend,
    /// While this is true, a closed lid does not suspend the computer.
    IgnoreLid(bool),
}

/// Starts the connections in threads of their own.
pub fn connect(events: &Sender<Event>) -> UnboundedSender<Order> {
    let (sender, mut orders) = unbounded();
    let system = events.clone();
    thread::spawn(move || {
        let mut ignores_lid = false;
        loop {
            match zbus::block_on(follow_login(&system, &mut orders, &mut ignores_lid)) {
                Ok(()) => tracing::info!("logind has restarted"),
                Err(error) => tracing::warn!("Could not talk to logind: {error}"),
            }
            thread::sleep(PAUSE);
        }
    });
    let apps = events.clone();
    thread::spawn(move || {
        if let Err(error) = zbus::block_on(serve_apps(&apps)) {
            tracing::warn!("Apps cannot keep the screen on: {error}");
        }
    });
    sender
}

enum Input {
    Signal(Message),
    Order(Order),
    /// Another process has the name of logind now.
    NewOwner,
}

/// Talks to logind until it ends.
async fn follow_login(
    events: &Sender<Event>,
    orders: &mut UnboundedReceiver<Order>,
    ignores_lid: &mut bool,
) -> zbus::Result<()> {
    let connection = Builder::system().method_timeout(PATIENCE).build().await?;
    let owners = owner_changes(&connection, LOGIN).await?;
    let owner = owner(&connection, LOGIN).await?;
    let session = session(&connection).await?;
    let mut inhibitor = Some(inhibit(&connection).await?);
    let mut lid = ignore_lid(&connection, *ignores_lid).await;
    let kept = kept(&connection).await?;
    let _ = events.send(Event::KeptBySystem(kept));

    let from_manager = signals(&connection, &owner, PATH.to_owned()).await?;
    let from_session = signals(&connection, &owner, session.as_str().to_owned()).await?;
    let signals = stream::select(from_manager, from_session).map(Input::Signal);
    let owners = owners.map(|_| Input::NewOwner);
    let mut inputs = stream::select(stream::select(signals, owners), orders.map(Input::Order));
    while let Some(input) = inputs.next().await {
        match input {
            Input::NewOwner => return Ok(()),
            Input::Order(Order::Hidden) => drop(inhibitor.take()),
            Input::Order(Order::Locked(locked)) => {
                let path = session.as_str();
                let call = connection.call_method(
                    Some(LOGIN),
                    path,
                    Some(SESSION),
                    "SetLockedHint",
                    &locked,
                );
                report(call.await);
            }
            Input::Order(Order::IgnoreLid(ignores)) => {
                *ignores_lid = ignores;
                drop(lid.take());
                lid = ignore_lid(&connection, ignores).await;
            }
            Input::Order(Order::Suspend) => {
                // The argument false forbids a question for a password, which nobody could answer.
                let call =
                    connection.call_method(Some(LOGIN), PATH, Some(MANAGER), "Suspend", &false);
                report(call.await);
            }
            Input::Signal(signal) => {
                let header = signal.header();
                let event = match header.member().map(MemberName::as_str) {
                    Some("PrepareForSleep") => {
                        let sleeps: bool = signal.body().deserialize()?;
                        if !sleeps {
                            inhibitor = Some(inhibit(&connection).await?);
                        }
                        if sleeps { Event::Sleep } else { Event::Wake }
                    }
                    Some("Lock") => Event::Lock,
                    Some("Unlock") => Event::Unlock,
                    Some("PropertiesChanged") => {
                        Event::KeptBySystem(self::kept(&connection).await?)
                    }
                    _ => continue,
                };
                let _ = events.send(event);
            }
        }
    }
    Ok(())
}

fn report<T>(result: zbus::Result<T>) {
    if let Err(error) = result {
        tracing::warn!("logind refused a request: {error}");
    }
}

/// Returns the unique name of the process that has a name on the bus. Nobody can choose a unique name.
async fn owner(connection: &Connection, name: &str) -> zbus::Result<String> {
    let reply =
        connection.call_method(Some(BUS), BUS_PATH, Some(BUS), "GetNameOwner", &name).await?;
    reply.body().deserialize()
}

async fn owner_changes(
    connection: &Connection,
    name: &'static str,
) -> zbus::Result<impl Stream<Item = Message> + use<>> {
    let rule = MatchRule::builder()
        .msg_type(message::Type::Signal)
        .sender(BUS)
        .interface(BUS)
        .member("NameOwnerChanged")
        .add_arg(name)
        .build()?;
    let changes = MessageStream::for_match_rule(rule, connection, None).await?;
    Ok(changes.filter_map(|message| {
        let real = |message: &Message| {
            message.header().sender().is_some_and(|sender| sender.as_str() == BUS)
        };
        future::ready(message.ok().filter(real))
    }))
}

/// Returns the signals of an object of logind.
async fn signals(
    connection: &Connection,
    owner: &str,
    path: String,
) -> zbus::Result<impl Stream<Item = Message> + use<>> {
    let rule = MatchRule::builder()
        .msg_type(message::Type::Signal)
        .sender(owner.to_owned())
        .path(path)
        .build()?;
    let messages = MessageStream::for_match_rule(rule, connection, None).await?;
    let owner = owner.to_owned();
    Ok(messages.filter_map(move |message| {
        let real = |message: &Message| {
            message.header().sender().is_some_and(|sender| sender.as_str() == owner)
        };
        future::ready(message.ok().filter(real))
    }))
}

/// Returns the object of this session.
async fn session(connection: &Connection) -> zbus::Result<OwnedObjectPath> {
    let id = env::var("XDG_SESSION_ID").unwrap_or_else(|_| "auto".to_owned());
    let reply = connection.call_method(Some(LOGIN), PATH, Some(MANAGER), "GetSession", &id).await?;
    reply.body().deserialize()
}

/// Asks logind to wait before a suspend. It waits until this file is closed, but five seconds at most.
async fn inhibit(connection: &Connection) -> zbus::Result<OwnedFd> {
    let body = ("sleep", "Jamb", "Lock the screen", "delay");
    let reply = connection.call_method(Some(LOGIN), PATH, Some(MANAGER), "Inhibit", &body).await?;
    reply.body().deserialize()
}

/// Asks logind to ignore the lid until this file is closed. If the lid is closed then, logind suspends the computer.
async fn ignore_lid(connection: &Connection, ignores: bool) -> Option<OwnedFd> {
    if !ignores {
        return None;
    }
    let body = ("handle-lid-switch", "Jamb", "Another monitor is connected", "block");
    let reply = connection.call_method(Some(LOGIN), PATH, Some(MANAGER), "Inhibit", &body).await;
    match reply.and_then(|reply| reply.body().deserialize()) {
        Ok(file) => Some(file),
        Err(error) => {
            tracing::warn!("logind does not ignore the lid: {error}");
            None
        }
    }
}

/// Returns true if a program keeps the session active.
async fn kept(connection: &Connection) -> zbus::Result<bool> {
    let body = (MANAGER, "BlockInhibited");
    let properties = Some("org.freedesktop.DBus.Properties");
    let reply = connection.call_method(Some(LOGIN), PATH, properties, "Get", &body).await?;
    let value: OwnedVariant = reply.body().deserialize()?;
    let value = String::try_from(value).unwrap_or_default();
    Ok(value.split(':').any(|kind| kind == "idle"))
}

/// The requests to keep the screen on, with the unique name of each app.
#[derive(Clone, Debug)]
struct Holders {
    apps: Arc<Mutex<BTreeMap<u32, String>>>,
    events: Sender<Event>,
}

impl Holders {
    fn change<T>(&self, change: impl FnOnce(&mut BTreeMap<u32, String>) -> T) -> T {
        let mut apps = self.apps.lock().unwrap_or_else(PoisonError::into_inner);
        let before = apps.is_empty();
        let result = change(&mut apps);
        if apps.is_empty() != before {
            let _ = self.events.send(Event::KeptByApp(before));
        }
        result
    }
}

#[derive(Debug)]
struct ScreenSaver {
    holders: Holders,
    next: u32,
}

#[expect(clippy::needless_pass_by_value, reason = "The macro decides the form of the methods")]
#[interface(name = "org.freedesktop.ScreenSaver")]
impl ScreenSaver {
    fn inhibit(
        &mut self,
        application_name: String,
        reason_for_inhibit: String,
        #[zbus(header)] header: Header<'_>,
    ) -> u32 {
        let number = self.next;
        self.next = self.next.wrapping_add(1).max(1);
        tracing::info!("{application_name} keeps the screen on: {reason_for_inhibit}");
        if let Some(sender) = header.sender() {
            self.holders.change(|apps| {
                if apps.len() < HOLDERS {
                    apps.insert(number, sender.to_string());
                }
            });
        }
        number
    }

    #[zbus(name = "UnInhibit")]
    fn uninhibit(&self, cookie: u32) {
        self.holders.change(|apps| apps.remove(&cookie));
    }
}

/// Offers the service, and ends the requests of the apps that end.
async fn serve_apps(events: &Sender<Event>) -> zbus::Result<()> {
    let holders = Holders { apps: Arc::default(), events: events.clone() };
    let service = || ScreenSaver { holders: holders.clone(), next: 1 };
    let connection = Builder::session()
        .serve_at("/org/freedesktop/ScreenSaver", service())
        .serve_at("/ScreenSaver", ScreenSaver { next: 1 << 31, ..service() })
        .name(SCREEN_SAVER)
        .build()
        .await?;
    let rule = MatchRule::builder()
        .msg_type(message::Type::Signal)
        .sender(BUS)
        .interface(BUS)
        .member("NameOwnerChanged")
        .build()?;
    let mut changes = MessageStream::for_match_rule(rule, &connection, None).await?;
    while let Some(change) = changes.next().await {
        if let Ok((name, _, new)) = change?.body().deserialize::<(String, String, String)>()
            && new.is_empty()
        {
            holders.change(|apps| apps.retain(|_, app| *app != name));
        }
    }
    Ok(())
}
