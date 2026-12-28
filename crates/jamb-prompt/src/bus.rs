//! Calls and signals that several parts of this program use.

use futures::future;
use futures::stream::{Stream, StreamExt};
use serde::de::DeserializeOwned;
use zbus::message::{Header, Type};
use zbus::{Connection, MatchRule, MessageStream};

/// The name of the bus itself.
const NAME: &str = "org.freedesktop.DBus";
const PATH: &str = "/org/freedesktop/DBus";

pub const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
pub const OBJECTS: &str = "org.freedesktop.DBus.ObjectManager";

/// Calls a method of the bus with a name.
pub async fn call_bus<T>(bus: &Connection, method: &str, name: &str) -> zbus::Result<T>
where
    T: DeserializeOwned + zbus::Type,
{
    call(bus, (NAME, PATH, NAME), method, &name).await
}

/// Calls a method of an object, which is the name of its service with its path and its interface.
pub async fn call<B, T>(
    bus: &Connection,
    (service, path, interface): (&str, &str, &str),
    method: &str,
    body: &B,
) -> zbus::Result<T>
where
    B: serde::Serialize + zbus::DynamicType,
    T: DeserializeOwned + zbus::Type,
{
    let reply = bus.call_method(Some(service), path, Some(interface), method, body).await?;
    reply.body().deserialize()
}

/// Returns a stream with each new owner of a name, which is empty if there is none.
pub async fn follow(
    bus: &Connection,
    name: &str,
) -> zbus::Result<impl Stream<Item = String> + Unpin + use<>> {
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(NAME)
        .interface(NAME)
        .member("NameOwnerChanged")
        .add_arg(name.to_owned())
        .build()?;
    let changes = MessageStream::for_match_rule(rule, bus, None).await?;
    Ok(changes.filter_map(|message| {
        let change = message.and_then(|message| {
            let (_, _, new) = message.body().deserialize::<(String, String, String)>()?;
            Ok(new)
        });
        future::ready(change.ok())
    }))
}

/// Waits until a program has left the bus. A bus uses the name of a program only once.
pub async fn end_of(bus: &Connection, name: &str) -> zbus::Result<()> {
    let mut owners = follow(bus, name).await?;
    // It can have ended before the program follows it.
    if call_bus::<bool>(bus, "NameHasOwner", name).await? {
        while owners.next().await.is_some_and(|owner| !owner.is_empty()) {}
    }
    Ok(())
}

/// Returns true if a message comes from the service with this name.
pub async fn is_from(bus: &Connection, header: &Header<'_>, name: &str) -> zbus::Result<bool> {
    let owner: String = call_bus(bus, "GetNameOwner", name).await?;
    Ok(header.sender().is_some_and(|sender| sender.as_str() == owner))
}
