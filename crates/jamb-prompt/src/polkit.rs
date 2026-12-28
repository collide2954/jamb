//! The agent of polkit, which decides whether a program can have the rights of an administrator.

#![expect(clippy::used_underscore_binding, reason = "The macro for services uses all arguments")]

use std::collections::HashMap;
use std::env;

use futures::channel::mpsc::UnboundedSender;
use futures::channel::oneshot;
use zbus::message::Header;
use zbus::{Connection, DBusError, OwnedObjectPath, OwnedVariant, Variant, interface};

use crate::agent::{Event, call_bus};
use crate::program::Program;
use crate::wire::{Rights, limited};

pub const NAME: &str = "org.freedesktop.PolicyKit1";
pub const PATH: &str = "/org/freedesktop/PolicyKit1/AuthenticationAgent";
const AUTHORITY: &str = "/org/freedesktop/PolicyKit1/Authority";

const LOGIN: &str = "org.freedesktop.login1";

const ROOT: u32 = 0;

#[derive(Debug, DBusError)]
#[zbus(prefix = "org.freedesktop.PolicyKit1.Error")]
pub enum Error {
    #[zbus(error)]
    Bus(zbus::Error),
    Failed(String),
    Cancelled(String),
}

/// The accounts that can allow an action, with a kind and properties for each one.
type Identities = Vec<(String, HashMap<String, OwnedVariant>)>;

#[derive(Debug)]
pub struct Agent {
    pub events: UnboundedSender<Event>,
}

impl Agent {
    /// Refuses all callers except polkit itself.
    async fn check(&self, header: &Header<'_>, bus: &Connection) -> Result<(), Error> {
        let owner: String = call_bus(bus, "GetNameOwner", NAME).await?;
        if header.sender().is_some_and(|sender| sender.as_str() == owner) {
            return Ok(());
        }
        Err(Error::Failed("Only polkit can request a password here".into()))
    }
}

#[expect(clippy::too_many_arguments, reason = "The interface of polkit defines the arguments")]
#[interface(name = "org.freedesktop.PolicyKit1.AuthenticationAgent")]
impl Agent {
    async fn begin_authentication(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
        action_id: String,
        message: String,
        _icon_name: String,
        details: HashMap<String, String>,
        cookie: String,
        identities: Identities,
    ) -> Result<(), Error> {
        self.check(&header, bus).await?;
        let own = uzers::get_current_uid();
        let account = choose(&identities, own);
        let user = account.and_then(uzers::get_user_by_uid);
        let user = user.ok_or_else(|| Error::Failed("No account can allow this action".into()))?;
        let process = |name: &str| details.get(name).and_then(|process| process.parse().ok());
        let rights = Rights {
            message: limited(if message.is_empty() { &action_id } else { &message }),
            program: program(process("polkit.subject-pid"), process("polkit.caller-pid")),
            user: user.name().to_string_lossy().into_owned(),
            is_other: account != Some(own),
            cookie,
        };
        let (answer, answered) = oneshot::channel();
        // Without a receiver, the program is about to end.
        let _ = self.events.unbounded_send(Event::Rights { rights, answer });
        match answered.await {
            Ok(true) => Ok(()),
            _ => Err(Error::Cancelled("The user has closed the dialog".into())),
        }
    }

    async fn cancel_authentication(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
        cookie: String,
    ) -> Result<(), Error> {
        self.check(&header, bus).await?;
        let _ = self.events.unbounded_send(Event::Withdraw(cookie));
        Ok(())
    }
}

/// Returns the program that wants to run an action. The other process checks its rights, which is often a system service.
/// But `pkexec` checks those of the process that has started it, which is systemd for an app of the launcher.
fn program(subject: Option<u32>, checker: Option<u32>) -> Option<Program> {
    let [subject, checker] = [subject, checker].map(|process| process.and_then(Program::of));
    let is_app = |program: &Program| program.app_id.is_some();
    let is_known = subject.as_ref().is_some_and(is_app);
    if is_known { subject } else { checker.filter(is_app).or(subject) }
}

/// Chooses the account whose password the user knows best. This is the own one, then that of root, then the first one.
fn choose(identities: &Identities, own: u32) -> Option<u32> {
    let user = |(kind, details): &(String, HashMap<String, OwnedVariant>)| match details.get("uid")
    {
        Some(id) if kind == "unix-user" => u32::try_from(id).ok(),
        _ => None,
    };
    let users: Vec<u32> = identities.iter().filter_map(user).collect();
    let known = [own, ROOT].into_iter().find(|id| users.contains(id));
    known.or_else(|| users.first().copied())
}

/// Registers this program for the session of the user.
pub async fn register(bus: &Connection) -> zbus::Result<()> {
    let manager = Some("org.freedesktop.login1.Manager");
    // A service of the user is in no session, and `auto` finds the one on the screen.
    let path = "/org/freedesktop/login1";
    let reply = bus.call_method(Some(LOGIN), path, manager, "GetSession", &"auto").await?;
    let path: OwnedObjectPath = reply.body().deserialize()?;
    let property = ("org.freedesktop.login1.Session", "Id");
    let properties = Some("org.freedesktop.DBus.Properties");
    let reply = bus.call_method(Some(LOGIN), &path, properties, "Get", &property).await?;
    let id: OwnedVariant = reply.body().deserialize()?;
    let subject = ("unix-session", HashMap::from([("session-id", Variant::from(id))]));
    let body = (subject, language(), PATH);
    let interface = Some("org.freedesktop.PolicyKit1.Authority");
    bus.call_method(Some(NAME), AUTHORITY, interface, "RegisterAuthenticationAgent", &body).await?;
    Ok(())
}

/// Returns the language for the messages of polkit.
fn language() -> String {
    let names = ["LC_ALL", "LC_MESSAGES", "LANG"].into_iter();
    let mut values = names.filter_map(|name| env::var(name).ok());
    values.find(|value| !value.is_empty()).unwrap_or_else(|| "C".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_own_account_comes_first() {
        let user = |id: u32| {
            ("unix-user".to_owned(), HashMap::from([("uid".to_owned(), OwnedVariant::from(id))]))
        };
        let group = ("unix-group".to_owned(), HashMap::from([("gid".to_owned(), 10_u32.into())]));
        assert_eq!(choose(&vec![user(0), user(1002), user(1001)], 1001), Some(1001));
        assert_eq!(choose(&vec![user(1002), user(0)], 1001), Some(0));
        assert_eq!(choose(&vec![group.clone(), user(1003), user(1002)], 1001), Some(1003));
        assert_eq!(choose(&vec![group], 1001), None);
    }
}
