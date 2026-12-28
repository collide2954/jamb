//! The start and the end of network connections.

use std::collections::HashMap;
use std::env;

use futures::StreamExt;
use zbus::connection::Builder;
use zbus::{Connection, MatchRule, MessageStream, OwnedObjectPath, OwnedVariant, Variant, message};

use crate::network::{ACTIVE, PATH, PROGRAM};
use crate::networks::{Cable, DEVICE, PROFILE, Point, Properties, Security, Tunnel, read_settings};
use crate::{PROPERTIES, connect, property, reason};

const PERSONAL: &str = "802-11-wireless-security";
const ACCOUNT: &str = "802-1x";

/// The permission to save a connection for all users.
const FOR_ALL: &str = "org.freedesktop.NetworkManager.settings.modify.system";

/// The path that leaves the choice to the program.
const ANY: &str = "/";

/// The reason why a connection did not start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// Another password can help.
    pub needs_password: bool,
    pub text: String,
}

impl Failure {
    fn new(text: impl Into<String>) -> Self {
        Self { needs_password: false, text: text.into() }
    }

    fn password(text: &str) -> Self {
        Self { needs_password: true, text: text.into() }
    }
}

impl From<zbus::Error> for Failure {
    fn from(error: zbus::Error) -> Self {
        Self::new(reason(&error))
    }
}

/// Turns the Wi-Fi radio on or off.
pub fn switch(is_on: bool) -> zbus::Result<()> {
    zbus::block_on(async {
        let connection = connect(Builder::system()).await?;
        let body = (PROGRAM, "WirelessEnabled", Variant::from(is_on));
        connection.call_method(Some(PROGRAM), PATH, Some(PROPERTIES), "Set", &body).await?;
        Ok(())
    })
}

/// Ends an active connection.
pub fn disconnect(active: &OwnedObjectPath) -> zbus::Result<()> {
    zbus::block_on(async {
        let connection = connect(Builder::system()).await?;
        let method = "DeactivateConnection";
        connection.call_method(Some(PROGRAM), PATH, Some(PROGRAM), method, &(active,)).await?;
        Ok(())
    })
}

/// Removes a saved connection.
pub fn remove(profile: &OwnedObjectPath) -> zbus::Result<()> {
    zbus::block_on(async {
        let connection = connect(Builder::system()).await?;
        connection.call_method(Some(PROGRAM), profile, Some(PROFILE), "Delete", &()).await?;
        Ok(())
    })
}

/// Connects a cable, and waits for the result.
pub fn connect_cable(cable: &Cable) -> Result<(), Failure> {
    zbus::block_on(async {
        let connection = connect(Builder::system()).await?;
        let any = OwnedObjectPath::try_from(ANY)?;
        activate(&connection, &any, Some(&cable.device), &any).await
    })
}

/// Connects a tunnel, and waits for the result.
pub fn connect_tunnel(tunnel: &Tunnel) -> Result<(), Failure> {
    zbus::block_on(async {
        let connection = connect(Builder::system()).await?;
        let any = OwnedObjectPath::try_from(ANY)?;
        activate(&connection, &tunnel.profile, None, &any).await
    })
}

/// Connects to a Wi-Fi network, and waits for the result. A password replaces the saved one.
pub fn connect_wifi(point: &Point, password: Option<&str>) -> Result<(), Failure> {
    zbus::block_on(async {
        let connection = connect(Builder::system()).await?;
        if let Some(profile) = &point.profile {
            if let Some(password) = password {
                change_password(&connection, profile, point.security, password).await?;
            }
            return activate(&connection, profile, Some(&point.device), &point.path).await;
        }
        let user = match may_save_for_all(&connection).await {
            Ok(true) => None,
            _ => env::var("USER").ok(),
        };
        let settings = settings(point, password, user.as_deref())?;
        let mut events = Events::new(&connection).await?;
        let body = (settings, &point.device, &point.path);
        let method = "AddAndActivateConnection";
        let reply =
            connection.call_method(Some(PROGRAM), PATH, Some(PROGRAM), method, &body).await?;
        let (profile, active): (OwnedObjectPath, OwnedObjectPath) = reply.body().deserialize()?;
        let result = events.result(&active, Some(&point.device)).await;
        if result.is_err() {
            // A connection that never worked would only try the same password again.
            connection.call_method(Some(PROGRAM), &profile, Some(PROFILE), "Delete", &()).await?;
        }
        result
    })
}

async fn activate(
    connection: &Connection,
    profile: &OwnedObjectPath,
    device: Option<&OwnedObjectPath>,
    point: &OwnedObjectPath,
) -> Result<(), Failure> {
    let mut events = Events::new(connection).await?;
    let any = OwnedObjectPath::try_from(ANY)?;
    let body = (profile, device.unwrap_or(&any), point);
    let method = "ActivateConnection";
    let reply = connection.call_method(Some(PROGRAM), PATH, Some(PROGRAM), method, &body).await?;
    let active: OwnedObjectPath = reply.body().deserialize()?;
    events.result(&active, device).await
}

/// Waits for the result of a tunnel that is connecting. The result is true if it works, and false if the user has ended it.
pub async fn follow_tunnel(connection: &Connection, profile: &str) -> Result<bool, Failure> {
    let mut events = Events::new(connection).await?;
    let all: Vec<OwnedObjectPath> =
        property(connection, PROGRAM, PATH, PROGRAM, "ActiveConnections").await?;
    for active in &all {
        // Another connection can end at any time.
        let found = property(connection, PROGRAM, active, ACTIVE, "Connection").await;
        if found.is_ok_and(|found: OwnedObjectPath| found.as_str() == profile) {
            if is_up(connection, active).await {
                return Ok(true);
            }
            events.result(active, None).await?;
            return Ok(is_up(connection, active).await);
        }
    }
    Ok(false)
}

async fn is_up(connection: &Connection, active: &OwnedObjectPath) -> bool {
    property(connection, PROGRAM, active, ACTIVE, "State").await.is_ok_and(|state: u32| state == 2)
}

async fn may_save_for_all(connection: &Connection) -> zbus::Result<bool> {
    let method = "GetPermissions";
    let reply = connection.call_method(Some(PROGRAM), PATH, Some(PROGRAM), method, &()).await?;
    let permissions: HashMap<String, String> = reply.body().deserialize()?;
    Ok(permissions.get(FOR_ALL).is_some_and(|answer| answer == "yes"))
}

/// Returns the settings of a new connection. The program adds the rest.
fn settings(
    point: &Point,
    password: Option<&str>,
    user: Option<&str>,
) -> zbus::Result<HashMap<String, Properties>> {
    let mut general =
        properties([("type", "802-11-wireless".into()), ("id", (&*point.name).into())])?;
    if let Some(user) = user {
        let users = Variant::from(vec![format!("user:{user}:")]);
        general.insert("permissions".into(), users.try_into()?);
    }
    let ssid = Variant::from(point.ssid.clone());
    let mut settings = HashMap::from([
        ("connection".to_owned(), general),
        ("802-11-wireless".to_owned(), properties([("ssid", ssid)])?),
    ]);
    let method = match point.security {
        Security::Open | Security::Old | Security::Account => None,
        Security::Encrypted => Some("owe"),
        Security::Password => Some("wpa-psk"),
        Security::NewPassword => Some("sae"),
    };
    if let Some(method) = method {
        let mut security = properties([("key-mgmt", method.into())])?;
        if let Some(password) = password {
            security.insert("psk".into(), Variant::from(password).try_into()?);
        }
        settings.insert(PERSONAL.into(), security);
    }
    Ok(settings)
}

fn properties<const N: usize>(values: [(&str, Variant<'_>); N]) -> zbus::Result<Properties> {
    let owned = |(name, value): (&str, Variant<'_>)| Ok((name.into(), value.try_into()?));
    values.into_iter().map(owned).collect()
}

/// Writes a new password into a saved connection.
async fn change_password(
    connection: &Connection,
    profile: &OwnedObjectPath,
    security: Security,
    password: &str,
) -> zbus::Result<()> {
    let mut settings = read_settings(connection, profile).await?;
    let (group, name) = match security {
        Security::Account => (ACCOUNT, "password"),
        _ => (PERSONAL, "psk"),
    };
    let group = settings.entry(group.into()).or_default();
    group.insert(name.into(), Variant::from(password).try_into()?);
    // With the number 0, the program itself stores the password, in a file that only root can read.
    group.insert(format!("{name}-flags"), OwnedVariant::from(0_u32));
    connection.call_method(Some(PROGRAM), profile, Some(PROFILE), "Update", &(settings,)).await?;
    Ok(())
}

/// The changes of the devices and of the active connections.
struct Events(MessageStream);

impl Events {
    /// Starts before the connection does, so that no event is missing.
    async fn new(connection: &Connection) -> zbus::Result<Self> {
        let rule = MatchRule::builder()
            .msg_type(message::Type::Signal)
            .sender(PROGRAM)
            .member("StateChanged")
            .path_namespace(PATH)
            .build()?;
        Ok(Self(MessageStream::for_match_rule(rule, connection, None).await?))
    }

    /// Waits until a connection works or has ended.
    async fn result(
        &mut self,
        active: &OwnedObjectPath,
        device: Option<&OwnedObjectPath>,
    ) -> Result<(), Failure> {
        let mut progress = Progress { has_device: device.is_some(), ..Progress::default() };
        while let Some(event) = self.0.next().await {
            let event = event?;
            let header = event.header();
            let Some((path, interface)) = header.path().zip(header.interface()) else {
                continue;
            };
            let is_from = |object: &OwnedObjectPath| path.as_str() == object.as_str();
            let result = if interface.as_str() == ACTIVE && is_from(active) {
                let (state, reason) = event.body().deserialize()?;
                progress.connection(state, reason)
            } else if interface.as_str() == DEVICE && device.is_some_and(is_from) {
                let (state, _, reason): (u32, u32, u32) = event.body().deserialize()?;
                progress.device(state, reason)
            } else {
                None
            };
            if let Some(result) = result {
                return result;
            }
        }
        Err(Failure::new("NetworkManager has ended"))
    }
}

/// The start of a connection. Its end and the reason of the device are two events, in any order.
#[derive(Debug, Default)]
struct Progress {
    has_device: bool,
    end: Option<u32>,
    failure: Option<u32>,
}

impl Progress {
    /// Uses the numbers of `NMActiveConnectionState` and `NMActiveConnectionStateReason`.
    fn connection(&mut self, state: u32, reason: u32) -> Option<Result<(), Failure>> {
        match state {
            2 => return Some(Ok(())),
            4 => self.end = Some(reason),
            _ => {}
        }
        self.result()
    }

    /// Uses the numbers of `NMDeviceState` and `NMDeviceStateReason`.
    fn device(&mut self, state: u32, reason: u32) -> Option<Result<(), Failure>> {
        match state {
            // The device has left the connection before this one.
            40..=100 => self.failure = None,
            110 | 120 => self.failure = Some(reason),
            30 if self.end.is_some() => self.failure = Some(reason),
            _ => {}
        }
        self.result()
    }

    fn result(&self) -> Option<Result<(), Failure>> {
        match (self.end?, self.failure) {
            // The user has ended the connection.
            (2, _) => Some(Ok(())),
            (end, None) if !self.has_device => Some(tunnel_result(end)),
            (_, failure) => failure.map(device_result),
        }
    }
}

/// Returns the meaning of a number of `NMActiveConnectionStateReason`.
fn tunnel_result(reason: u32) -> Result<(), Failure> {
    Err(Failure::new(match reason {
        2 => return Ok(()),
        6 => "The server did not answer in time",
        7 | 8 => "The program for this kind of connection did not start",
        9 => "It needs a password",
        10 => "The server refused the login",
        0 | 1 => "The connection has ended",
        _ => return Err(Failure::new(format!("NetworkManager reported the reason {reason}"))),
    }))
}

/// Returns the meaning of a number of `NMDeviceStateReason`.
fn device_result(reason: u32) -> Result<(), Failure> {
    Err(match reason {
        // The user has ended the connection, or started another one.
        39 | 60 => return Ok(()),
        7 => Failure::password("The password is wrong"),
        8..=11 => Failure::password("The network refused the password or did not answer"),
        5 | 15..=17 => Failure::new("The network assigned no address"),
        40 => Failure::new("The cable is not connected"),
        53 => Failure::new("The network is out of range"),
        0 | 1 => Failure::new("The connection has ended"),
        _ => Failure::new(format!("NetworkManager reported the reason {reason}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device() -> Progress {
        Progress { has_device: true, ..Progress::default() }
    }

    #[test]
    fn a_wrong_password_needs_another_one() {
        let wrong = Some(Err(Failure::password("The password is wrong")));
        let mut progress = device();
        assert_eq!(progress.device(120, 7), None);
        assert_eq!(progress.connection(4, 3), wrong);

        // The end can also come first.
        let mut progress = device();
        assert_eq!(progress.connection(4, 3), None);
        assert_eq!(progress.device(120, 7), wrong);
    }

    #[test]
    fn the_end_of_the_connection_before_is_not_a_failure() {
        let mut progress = device();
        assert_eq!(progress.device(110, 60), None);
        assert_eq!(progress.device(30, 60), None);
        assert_eq!(progress.device(40, 0), None);
        assert_eq!(progress.connection(4, 3), None);
        assert_eq!(progress.device(120, 53), Some(device_result(53)));
        assert!(!device_result(53).unwrap_err().needs_password);
    }

    #[test]
    fn a_connection_that_the_user_ends_is_not_a_failure() {
        assert_eq!(device().connection(4, 2), Some(Ok(())));
        let mut progress = device();
        assert_eq!(progress.device(110, 39), None);
        assert_eq!(progress.connection(4, 3), Some(Ok(())));
        assert_eq!(Progress::default().connection(4, 2), Some(Ok(())));
    }

    #[test]
    fn a_tunnel_reports_its_own_reason() {
        let result = Progress::default().connection(4, 10);
        assert_eq!(result, Some(Err(Failure::new("The server refused the login"))));
        assert_eq!(Progress::default().connection(2, 1), Some(Ok(())));
    }
}
