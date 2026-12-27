//! What the bar and the lock screen show about the computer. Each module has a function `watch`, which returns a stream
//! with the present value and then each new one.

pub mod battery;
pub mod music;
pub mod network;

use std::time::Duration;

use zbus::connection::Builder;

use zbus::{Connection, MatchRule, OwnedVariant, message};

const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// The time in which a program has to answer. One that hangs must not stop the others.
const PATIENCE: Duration = Duration::from_secs(2);

async fn connect(builder: Builder<'static>) -> zbus::Result<Connection> {
    builder.method_timeout(PATIENCE).build().await
}

/// Reads a property of an object.
async fn property<T>(
    connection: &Connection,
    program: &str,
    path: &str,
    interface: &str,
    name: &str,
) -> zbus::Result<T>
where
    T: TryFrom<OwnedVariant>,
{
    let reply = connection
        .call_method(Some(program), path, Some(PROPERTIES), "Get", &(interface, name))
        .await?;
    let value: OwnedVariant = reply.body().deserialize()?;
    T::try_from(value).map_err(|_| zbus::Error::Failure(format!("{name} has another type")))
}

/// Returns the rule for the changes of properties below a path.
fn changes(path: &'static str) -> zbus::Result<MatchRule<'static>> {
    MatchRule::builder()
        .msg_type(message::Type::Signal)
        .interface(PROPERTIES)
        .member("PropertiesChanged")
        .path_namespace(path)
        .build()
}
