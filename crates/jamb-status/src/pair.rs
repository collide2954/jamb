//! The connections to Bluetooth devices, and the search for new ones.

use std::thread;
use std::time::Duration;

use futures::StreamExt;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use zbus::connection::Builder;
use zbus::{Connection, OwnedObjectPath, Variant, fdo, interface};

use crate::bluetooth::{ADAPTER, DEVICE, Device, PROGRAM, adapter, read_objects};
use crate::{PROPERTIES, connect, radio, reason};

const AGENT: &str = "/org/jamb/agent";
const AGENTS: &str = "org.bluez.AgentManager1";

/// The time for a connection, which can wait for the user of the other device.
const LONG: Duration = Duration::from_secs(90);

/// The time in which the adapter returns after the radio is on.
const RETURN: Duration = Duration::from_secs(6);
const STEP: Duration = Duration::from_millis(200);

/// The code of old headphones and mice, which show none.
const OLD_CODE: &str = "0000";

/// A question of a new device.
#[derive(Clone, Debug)]
pub enum Request {
    /// Both devices show a number, and the user has to compare them.
    Compare { code: String, answer: UnboundedSender<bool> },
    /// The user has to type a number on the new device.
    Type { code: String },
    /// The device has stopped before the end.
    End,
}

/// The function that shows a question to the user.
pub type Ask = Box<dyn Fn(Request) + Send + Sync>;

/// Turns the radio on or off.
pub fn switch(is_on: bool) -> Result<(), String> {
    let switched = radio::switch(is_on);
    zbus::block_on(async {
        let connection = connect(Builder::system()).await.map_err(|error| reason(&error))?;
        if !is_on {
            // The kernel has already turned the adapter off.
            return if switched.is_ok() { Ok(()) } else { set_power(&connection, false).await };
        }
        let mut result = set_power(&connection, true).await;
        let mut waited = Duration::ZERO;
        while result.is_err() && waited < RETURN {
            thread::sleep(STEP);
            waited += STEP;
            result = set_power(&connection, true).await;
        }
        result
    })
}

async fn set_power(connection: &Connection, is_on: bool) -> Result<(), String> {
    let objects = read_objects(connection).await.map_err(|error| reason(&error))?;
    let path = adapter(&objects).ok_or("The computer found no Bluetooth adapter")?;
    let body = (ADAPTER, "Powered", Variant::from(is_on));
    let reply = connection.call_method(Some(PROGRAM), path, Some(PROPERTIES), "Set", &body).await;
    reply.map(|_| ()).map_err(|error| words(&error))
}

/// Searches for new devices until this program ends. It returns only after an error.
pub fn search() -> String {
    let start = async {
        let connection = connect(Builder::system()).await?;
        let objects = read_objects(&connection).await?;
        if let Some(path) = adapter(&objects) {
            let method = "StartDiscovery";
            connection.call_method(Some(PROGRAM), path, Some(ADAPTER), method, &()).await?;
        }
        Ok(connection)
    };
    match zbus::block_on(start) {
        // The service ends the search with this connection.
        Ok(_connection) => loop {
            thread::park();
        },
        Err(error) => words(&error),
    }
}

/// Connects a device that is not new, and waits for the result.
pub fn connect_device(device: &Device) -> Result<(), String> {
    call(device, "Connect")
}

/// Ends a connection, also one that has not started completely.
pub fn disconnect_device(device: &Device) -> Result<(), String> {
    call(device, "Disconnect")
}

/// Stops the pairing with a new device.
pub fn cancel(device: &Device) -> Result<(), String> {
    call(device, "CancelPairing")
}

/// Removes a device, which is new again after this.
pub fn remove(device: &Device) -> Result<(), String> {
    let remove = async {
        let connection = connect(Builder::system()).await?;
        let path = device.path.as_str();
        let adapter = path.rsplit_once('/').map_or(path, |(adapter, _)| adapter);
        let body = (&device.path,);
        connection.call_method(Some(PROGRAM), adapter, Some(ADAPTER), "RemoveDevice", &body).await
    };
    zbus::block_on(remove).map(|_| ()).map_err(|error| words(&error))
}

fn call(device: &Device, method: &str) -> Result<(), String> {
    let call = async {
        let connection = Builder::system().method_timeout(LONG).build().await?;
        call_device(&connection, &device.path, method).await
    };
    zbus::block_on(call).map_err(|error| words(&error))
}

async fn call_device(
    connection: &Connection,
    path: &OwnedObjectPath,
    method: &str,
) -> zbus::Result<()> {
    connection.call_method(Some(PROGRAM), path, Some(DEVICE), method, &()).await?;
    Ok(())
}

/// Pairs with a new device and connects it. The questions of the device go to the user.
pub fn pair(device: &Device, ask: Ask) -> Result<(), String> {
    let pair = async {
        let agent = Agent { device: device.path.clone(), ask };
        let builder = Builder::system().method_timeout(LONG).serve_at(AGENT, agent);
        let connection = builder.build().await?;
        let agent = OwnedObjectPath::try_from(AGENT)?;
        // With this ability, the service never requests a number that only the other device shows.
        let body = (&agent, "DisplayYesNo");
        let base = "/org/bluez";
        connection.call_method(Some(PROGRAM), base, Some(AGENTS), "RegisterAgent", &body).await?;
        call_device(&connection, &device.path, "Pair").await?;
        // A trusted device can connect by itself later, such as headphones that the user turns on.
        let body = (DEVICE, "Trusted", Variant::from(true));
        let path = &device.path;
        connection.call_method(Some(PROGRAM), path, Some(PROPERTIES), "Set", &body).await?;
        match call_device(&connection, path, "Connect").await {
            // The device stays paired, such as a phone that only sends files.
            Err(error) if is_useless(&error) => Ok(()),
            result => result,
        }
    };
    zbus::block_on(pair).map_err(|error| words(&error))
}

/// The part that the service calls for the questions of a new device.
struct Agent {
    device: OwnedObjectPath,
    ask: Ask,
}

impl Agent {
    /// Refuses all devices except the one that the user has chosen.
    fn check(&self, device: &OwnedObjectPath) -> fdo::Result<()> {
        if *device == self.device {
            return Ok(());
        }
        Err(fdo::Error::AccessDenied("The user has not chosen this device".into()))
    }
}

#[expect(
    clippy::needless_pass_by_value,
    clippy::unused_self,
    reason = "The interface of the service defines the arguments"
)]
#[interface(name = "org.bluez.Agent1")]
impl Agent {
    async fn request_confirmation(&self, device: OwnedObjectPath, passkey: u32) -> fdo::Result<()> {
        self.check(&device)?;
        let (answer, mut answers) = unbounded();
        (self.ask)(Request::Compare { code: format!("{passkey:06}"), answer });
        match answers.next().await {
            Some(true) => Ok(()),
            _ => Err(fdo::Error::AccessDenied("The numbers are different".into())),
        }
    }

    fn display_passkey(
        &self,
        device: OwnedObjectPath,
        passkey: u32,
        entered: u16,
    ) -> fdo::Result<()> {
        self.check(&device)?;
        // The service repeats the call after each key.
        if entered == 0 {
            (self.ask)(Request::Type { code: format!("{passkey:06}") });
        }
        Ok(())
    }

    fn display_pin_code(&self, device: OwnedObjectPath, pincode: String) -> fdo::Result<()> {
        self.check(&device)?;
        (self.ask)(Request::Type { code: pincode });
        Ok(())
    }

    fn request_pin_code(&self, device: OwnedObjectPath) -> fdo::Result<String> {
        self.check(&device).map(|()| OLD_CODE.into())
    }

    fn request_authorization(&self, device: OwnedObjectPath) -> fdo::Result<()> {
        self.check(&device)
    }

    fn authorize_service(&self, device: OwnedObjectPath, uuid: String) -> fdo::Result<()> {
        // The user has chosen the device with all its services.
        drop(uuid);
        self.check(&device)
    }

    fn cancel(&self) {
        (self.ask)(Request::End);
    }

    fn release(&self) {}
}

fn is_useless(error: &zbus::Error) -> bool {
    let zbus::Error::MethodError(name, text, _) = error else {
        return false;
    };
    let name = name.as_str();
    name.ends_with(".NotAvailable")
        || name.ends_with(".ProfileUnavailable")
        || text.as_deref().is_some_and(|text| text.ends_with("profile-unavailable"))
}

fn words(error: &zbus::Error) -> String {
    match error {
        zbus::Error::MethodError(..) if is_useless(error) => {
            "The device has nothing that this computer can use".into()
        }
        zbus::Error::MethodError(name, text, _) => {
            plain(name.as_str(), text.as_deref().unwrap_or_default()).into()
        }
        error => reason(error),
    }
}

/// Returns the reason of an error in plain words, because the service has only names for its reasons.
fn plain<'a>(name: &'a str, text: &'a str) -> &'a str {
    // The names start with the kind of the connection, which does not matter here.
    let cause = text.split_once("-connection-").map_or("", |(_, cause)| cause);
    match (name.rsplit('.').next().unwrap_or_default(), cause) {
        (_, "page-timeout" | "timeout" | "aborted-by-local" | "abort-by-local")
        | ("ConnectionAttemptFailed" | "AuthenticationTimeout" | "NoReply", _) => {
            "The device did not answer"
        }
        (_, "key-missing") => "The device has forgotten this computer. Remove it and add it again.",
        (_, "refused" | "aborted-by-remote" | "abort-by-remote")
        | ("AuthenticationFailed" | "AuthenticationRejected" | "AuthenticationCanceled", _) => {
            "The device refused"
        }
        (_, "busy" | "concurrent-connection-limit") | ("InProgress" | "Busy", _) => {
            "Bluetooth is busy with another connection"
        }
        ("NotReady", _) | (_, "adapter-not-powered") => "Bluetooth is off",
        _ if text.is_empty() => name,
        _ => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_names_of_the_service_become_words() {
        for (name, text, expected) in [
            ("Failed", "br-connection-page-timeout", "The device did not answer"),
            ("Failed", "le-connection-abort-by-local", "The device did not answer"),
            ("Failed", "br-connection-refused", "The device refused"),
            ("AuthenticationFailed", "Authentication Failed", "The device refused"),
            ("InProgress", "In Progress", "Bluetooth is busy with another connection"),
            ("Failed", "br-connection-adapter-not-powered", "Bluetooth is off"),
            ("Failed", "br-connection-memory-allocation", "br-connection-memory-allocation"),
            ("Failed", "", "org.bluez.Error.Failed"),
        ] {
            assert_eq!(plain(&format!("org.bluez.Error.{name}"), text), expected);
        }
    }
}
