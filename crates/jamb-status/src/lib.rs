//! The state of the computer that Jamb shows. A function `watch` returns a stream with the present value and then each new
//! one.

pub mod battery;
pub mod bluetooth;
pub mod join;
pub mod light;
pub mod login;
pub mod music;
pub mod network;
pub mod networks;
pub mod notice;
pub mod pair;
pub mod power;
mod radio;
pub mod wpctl;

use std::time::Duration;

use zbus::connection::Builder;

use zbus::{Connection, DBusError as _, MatchRule, OwnedVariant, message};

const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const OBJECTS: &str = "org.freedesktop.DBus.ObjectManager";

/// The time in which a program has to answer. One that hangs must not stop the others.
const PATIENCE: Duration = Duration::from_secs(2);

async fn connect(builder: Builder<'static>) -> zbus::Result<Connection> {
    builder.method_timeout(PATIENCE).build().await
}

/// Returns the reason of an error in the words of the service.
pub fn reason(error: &zbus::Error) -> String {
    match error {
        zbus::Error::MethodError(_, Some(text), _) => text.clone(),
        zbus::Error::FDO(error) => error.description().unwrap_or_default().to_owned(),
        error => error.to_string(),
    }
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
