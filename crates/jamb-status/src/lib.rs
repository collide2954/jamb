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
use std::{io, thread};

use futures::channel::mpsc::UnboundedSender;
use zbus::connection::Builder;
use zbus::{Connection, DBusError as _, MatchRule, OwnedVariant, fdo, message};

const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const OBJECTS: &str = "org.freedesktop.DBus.ObjectManager";

/// The time in which a program has to answer. One that hangs must not stop the others.
const PATIENCE: Duration = Duration::from_secs(2);

/// The time until the next look at a service that did not answer.
const AGAIN: Duration = Duration::from_secs(1);

async fn connect(builder: Builder<'static>) -> zbus::Result<Connection> {
    builder.method_timeout(PATIENCE).build().await
}

/// Returns true if a program did not answer in time. It is only busy, so its last state is still the best one.
fn is_late(error: &zbus::Error) -> bool {
    matches!(error, zbus::Error::InputOutput(error) if error.kind() == io::ErrorKind::TimedOut)
}

/// Returns true if no program has the name of the service.
fn is_missing(error: &zbus::Error) -> bool {
    match error {
        zbus::Error::MethodError(name, ..) => name.ends_with(".ServiceUnknown"),
        zbus::Error::FDO(error) => matches!(**error, fdo::Error::ServiceUnknown(_)),
        _ => false,
    }
}

/// Follows a service until nobody needs its state any more, also over its end and its next start. Until then, a service that
/// does not run has the empty state.
fn follow_again<T: Default>(
    sender: &UnboundedSender<T>,
    mut follow: impl FnMut() -> zbus::Result<()>,
) {
    while !sender.is_closed() {
        let is_late = matches!(follow(), Err(error) if is_late(&error));
        if !is_late && sender.unbounded_send(T::default()).is_err() {
            return;
        }
        thread::sleep(AGAIN);
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_service_without_a_program_is_missing() {
        let error = |error| zbus::Error::FDO(Box::new(error));
        assert!(is_missing(&error(fdo::Error::ServiceUnknown("No program".into()))));
        assert!(!is_missing(&error(fdo::Error::Failed("The network is gone".into()))));
    }
}
