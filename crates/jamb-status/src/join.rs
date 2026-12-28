//! The start and the end of network connections.

use std::collections::HashMap;
use std::env;

use futures::StreamExt;
use zbus::connection::Builder;
use zbus::{Connection, MatchRule, MessageStream, OwnedObjectPath, OwnedVariant, Variant, message};

use crate::network::{ACTIVE, PATH, PROGRAM};
use crate::networks::{
    Cable, DEVICE, PROFILE, Point, Properties, SETTINGS_PATH, Security, Settings, Tunnel,
    read_settings,
};
use crate::{PROPERTIES, connect, is_missing, property, reason};

const SECURITY: &str = "802-11-wireless-security";

/// The group of the settings with the login to a network.
pub const ACCOUNT: &str = "802-1x";

/// The service of the password dialog for the login to a network. Its interface has the same name.
pub const DIALOG: &str = "io.github.collide2954.Jamb.Accounts";
pub const DIALOG_PATH: &str = "/io/github/collide2954/Jamb/Accounts";

/// The numbers of `NMSettingSecretFlags`: the program itself has the password, its agent has it, or it is not saved.
pub const IN_PROGRAM: u32 = 0;
pub const IN_AGENT: u32 = 1;
pub const NOT_SAVED: u32 = 2;

const SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";

/// The permission to save a connection for all users.
const FOR_ALL: &str = "org.freedesktop.NetworkManager.settings.modify.system";

/// The path that leaves the choice to the program.
const ANY: &str = "/";

/// The reason why a connection did not start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// Another password can help.
    pub needs_password: bool,
    /// A sentence, or two words for the row of the network if another password can help.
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
        activate(&connection, &any, Some(&cable.device), &any).await.map(|_| ())
    })
}

/// Connects a tunnel, and waits for the result.
pub fn connect_tunnel(tunnel: &Tunnel) -> Result<(), Failure> {
    zbus::block_on(async {
        let connection = connect(Builder::system()).await?;
        let any = OwnedObjectPath::try_from(ANY)?;
        activate(&connection, &tunnel.profile, None, &any).await.map(|_| ())
    })
}

/// Connects to a Wi-Fi network, and waits for the result. A password replaces the saved one.
pub fn connect_wifi(point: &Point, password: Option<&str>) -> Result<(), Failure> {
    zbus::block_on(async {
        let connection = connect(Builder::system()).await?;
        if let Some(profile) = &point.profile {
            if let Some(password) = password {
                let own = (SECURITY, "psk", IN_PROGRAM);
                change_password(&connection, profile, own, Some(password)).await?;
            }
            let place = (&point.device, &point.path);
            return activate(&connection, profile, Some(place.0), place.1).await.map(|_| ());
        }
        let user = match may_save_for_all(&connection).await {
            Ok(true) => None,
            _ => env::var("USER").ok(),
        };
        let settings = settings(point, password, user.as_deref())?;
        let (profile, result) = add(&connection, settings, (&point.device, &point.path)).await?;
        if result.is_err() {
            // A connection that never worked would only try the same password again.
            connection.call_method(Some(PROGRAM), &profile, Some(PROFILE), "Delete", &()).await?;
        }
        result.map(|_| ())
    })
}

/// Opens the password dialog for the login to a network. The dialog also connects to the network.
pub fn ask_account(point: &Point) -> Result<(), Failure> {
    zbus::block_on(async {
        let connection = connect(Builder::session()).await?;
        let none = OwnedObjectPath::try_from(ANY)?;
        let profile = point.profile.as_ref().unwrap_or(&none);
        let body = (&point.device, &point.path, profile);
        let call =
            connection.call_method(Some(DIALOG), DIALOG_PATH, Some(DIALOG), "Connect", &body);
        match call.await {
            Ok(_) => Ok(()),
            Err(error) if is_missing(&error) => {
                Err(Failure::new("The password dialog does not run"))
            }
            Err(error) => Err(error.into()),
        }
    })
}

/// The login to a new network.
#[derive(Clone, Copy, Debug)]
pub struct Account<'a> {
    /// The number of the new connection.
    pub id: &'a str,
    pub user: &'a str,
    /// The network needs a certificate of this domain, from an authority that the system trusts.
    pub domain: &'a str,
}

/// Connects to a new network with an account, and waits for the result, which is false if the user has ended the connection.
/// The program requests the password from its agent, and does not save it.
pub async fn connect_account(
    connection: &Connection,
    ssid: &[u8],
    account: Account<'_>,
    place: (&OwnedObjectPath, &OwnedObjectPath),
) -> Result<bool, Failure> {
    let user = env::var("USER").ok();
    let settings = account_settings(ssid, account, user.as_deref())?;
    add(connection, settings, place).await?.1
}

/// Adds a connection and starts it at a device and an access point. The result is that of `Events::result`.
async fn add(
    connection: &Connection,
    settings: Settings,
    (device, point): (&OwnedObjectPath, &OwnedObjectPath),
) -> Result<(OwnedObjectPath, Result<bool, Failure>), Failure> {
    let mut events = Events::new(connection).await?;
    let body = (settings, device, point);
    let method = "AddAndActivateConnection";
    let reply = connection.call_method(Some(PROGRAM), PATH, Some(PROGRAM), method, &body).await?;
    let (profile, active): (OwnedObjectPath, OwnedObjectPath) = reply.body().deserialize()?;
    Ok((profile, events.result(&active, Some(device)).await))
}

/// Returns the saved connection with a number.
pub async fn find(connection: &Connection, id: &str) -> zbus::Result<OwnedObjectPath> {
    let method = "GetConnectionByUuid";
    let reply =
        connection.call_method(Some(PROGRAM), SETTINGS_PATH, Some(SETTINGS), method, &id).await?;
    reply.body().deserialize()
}

/// Removes the connection with a number, which also ends it.
pub async fn forget(connection: &Connection, id: &str) -> zbus::Result<()> {
    let Ok(profile) = find(connection, id).await else {
        // The program has not added it.
        return Ok(());
    };
    connection.call_method(Some(PROGRAM), &profile, Some(PROFILE), "Delete", &()).await?;
    Ok(())
}

/// Starts a saved connection, and waits for the result, which is false if the user has ended it.
pub async fn activate(
    connection: &Connection,
    profile: &OwnedObjectPath,
    device: Option<&OwnedObjectPath>,
    point: &OwnedObjectPath,
) -> Result<bool, Failure> {
    let mut events = Events::new(connection).await?;
    let any = OwnedObjectPath::try_from(ANY)?;
    let body = (profile, device.unwrap_or(&any), point);
    let method = "ActivateConnection";
    let reply = connection.call_method(Some(PROGRAM), PATH, Some(PROGRAM), method, &body).await?;
    let active: OwnedObjectPath = reply.body().deserialize()?;
    events.result(&active, device).await
}

/// Waits for the result of a saved connection that is starting. The result is true if it works, and false if the user has
/// ended it.
pub async fn follow(connection: &Connection, profile: &str) -> Result<bool, Failure> {
    let mut events = Events::new(connection).await?;
    let Some(active) = find_active(connection, profile).await? else {
        return Ok(false);
    };
    let state = property(connection, PROGRAM, &active, ACTIVE, "State").await;
    if state.is_ok_and(|state: u32| state == 2) {
        return Ok(true);
    }
    // The device of a tunnel is that of the connection below it, which does not end with the tunnel.
    let is_tunnel: bool = property(connection, PROGRAM, &active, ACTIVE, "Vpn").await?;
    let devices: Vec<OwnedObjectPath> =
        property(connection, PROGRAM, &active, ACTIVE, "Devices").await?;
    events.result(&active, devices.first().filter(|_| !is_tunnel)).await
}

/// Ends a saved connection that is starting or that works.
pub async fn end(connection: &Connection, profile: &str) -> zbus::Result<()> {
    if let Some(active) = find_active(connection, profile).await? {
        let method = "DeactivateConnection";
        connection.call_method(Some(PROGRAM), PATH, Some(PROGRAM), method, &(active,)).await?;
    }
    Ok(())
}

async fn find_active(
    connection: &Connection,
    profile: &str,
) -> zbus::Result<Option<OwnedObjectPath>> {
    let all: Vec<OwnedObjectPath> =
        property(connection, PROGRAM, PATH, PROGRAM, "ActiveConnections").await?;
    for active in all {
        // Another connection can end at any time.
        let found = property(connection, PROGRAM, &active, ACTIVE, "Connection").await;
        if found.is_ok_and(|found: OwnedObjectPath| found.as_str() == profile) {
            return Ok(Some(active));
        }
    }
    Ok(None)
}

async fn may_save_for_all(connection: &Connection) -> zbus::Result<bool> {
    let method = "GetPermissions";
    let reply = connection.call_method(Some(PROGRAM), PATH, Some(PROGRAM), method, &()).await?;
    let permissions: HashMap<String, String> = reply.body().deserialize()?;
    Ok(permissions.get(FOR_ALL).is_some_and(|answer| answer == "yes"))
}

/// Returns the settings of a new connection. The program adds the rest.
fn settings(point: &Point, password: Option<&str>, user: Option<&str>) -> zbus::Result<Settings> {
    let mut general =
        properties([("type", "802-11-wireless".into()), ("id", (&*point.name).into())])?;
    if let Some(user) = user {
        general.insert("permissions".into(), only_for(user)?);
    }
    let ssid = Variant::from(point.ssid.clone());
    let mut settings = HashMap::from([
        ("connection".to_owned(), general),
        ("802-11-wireless".to_owned(), properties([("ssid", ssid)])?),
    ]);
    let method = match point.security {
        Security::Open | Security::Old | Security::Account | Security::Certificate => None,
        Security::Encrypted => Some("owe"),
        Security::Password => Some("wpa-psk"),
        Security::NewPassword => Some("sae"),
    };
    if let Some(method) = method {
        let mut security = properties([("key-mgmt", method.into())])?;
        if let Some(password) = password {
            security.insert("psk".into(), Variant::from(password).try_into()?);
        }
        settings.insert(SECURITY.into(), security);
    }
    Ok(settings)
}

/// Returns the settings of a new connection with an account. Only this user can use it, because their keyring has the password.
fn account_settings(
    ssid: &[u8],
    account: Account<'_>,
    user: Option<&str>,
) -> zbus::Result<Settings> {
    let name = String::from_utf8_lossy(ssid);
    let mut general = properties([
        ("type", "802-11-wireless".into()),
        ("id", name.trim().into()),
        ("uuid", account.id.into()),
    ])?;
    if let Some(user) = user {
        general.insert("permissions".into(), only_for(user)?);
    }
    Ok(HashMap::from([
        ("connection".to_owned(), general),
        ("802-11-wireless".to_owned(), properties([("ssid", ssid.to_vec().into())])?),
        (SECURITY.to_owned(), properties([("key-mgmt", "wpa-eap".into())])?),
        (
            ACCOUNT.to_owned(),
            properties([
                // The network chooses one of these methods. Both send the password only after the check of the certificate.
                ("eap", vec!["peap", "ttls"].into()),
                ("phase2-auth", "mschapv2".into()),
                ("identity", account.user.into()),
                ("system-ca-certs", true.into()),
                ("domain-suffix-match", account.domain.into()),
                ("password-flags", NOT_SAVED.into()),
            ])?,
        ),
    ]))
}

/// Returns the permission for one user.
fn only_for(user: &str) -> zbus::Result<OwnedVariant> {
    Variant::from(vec![format!("user:{user}:")]).try_into()
}

fn properties<const N: usize>(values: [(&str, Variant<'_>); N]) -> zbus::Result<Properties> {
    let owned = |(name, value): (&str, Variant<'_>)| Ok((name.into(), value.try_into()?));
    values.into_iter().map(owned).collect()
}

/// Changes a password of a saved connection, and who has it. The password is that with a name in a group of the settings.
pub async fn change_password(
    connection: &Connection,
    profile: &OwnedObjectPath,
    (group, name, owner): (&str, &str, u32),
    password: Option<&str>,
) -> zbus::Result<()> {
    let mut settings = read_settings(connection, profile).await?;
    let group = settings.entry(group.into()).or_default();
    if let Some(password) = password {
        group.insert(name.into(), Variant::from(password).try_into()?);
    }
    group.insert(format!("{name}-flags"), OwnedVariant::from(owner));
    connection.call_method(Some(PROGRAM), profile, Some(PROFILE), "Update", &(settings,)).await?;
    Ok(())
}

/// Removes the passwords of a saved connection.
pub async fn clear_passwords(
    connection: &Connection,
    profile: &OwnedObjectPath,
) -> zbus::Result<()> {
    connection.call_method(Some(PROGRAM), profile, Some(PROFILE), "ClearSecrets", &()).await?;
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

    /// Waits until a connection works or has ended. The result is false if the user has ended it.
    async fn result(
        &mut self,
        active: &OwnedObjectPath,
        device: Option<&OwnedObjectPath>,
    ) -> Result<bool, Failure> {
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
    fn connection(&mut self, state: u32, reason: u32) -> Option<Result<bool, Failure>> {
        match state {
            2 => return Some(Ok(true)),
            4 => self.end = Some(reason),
            _ => {}
        }
        self.result()
    }

    /// Uses the numbers of `NMDeviceState` and `NMDeviceStateReason`.
    fn device(&mut self, state: u32, reason: u32) -> Option<Result<bool, Failure>> {
        match state {
            // The device has left the connection before this one.
            40..=100 => self.failure = None,
            110 | 120 => self.failure = Some(reason),
            30 if self.end.is_some() => self.failure = Some(reason),
            _ => {}
        }
        self.result()
    }

    fn result(&self) -> Option<Result<bool, Failure>> {
        match (self.end?, self.failure) {
            // The user has ended the connection.
            (2, _) => Some(Ok(false)),
            (end, None) if !self.has_device => Some(tunnel_result(end)),
            (_, failure) => failure.map(device_result),
        }
    }
}

/// Returns the meaning of a number of `NMActiveConnectionStateReason`.
fn tunnel_result(reason: u32) -> Result<bool, Failure> {
    Err(Failure::new(match reason {
        2 => return Ok(false),
        6 => "The server did not answer in time",
        7 | 8 => "The program for this kind of connection did not start",
        9 => "It needs a password",
        10 => "The server refused the login",
        0 | 1 => "The connection has ended",
        _ => return Err(Failure::new(format!("NetworkManager reported the reason {reason}"))),
    }))
}

/// Returns the meaning of a number of `NMDeviceStateReason`.
fn device_result(reason: u32) -> Result<bool, Failure> {
    Err(match reason {
        // The user has ended the connection, or started another one.
        39 | 60 => return Ok(false),
        7 => Failure::password("wrong password"),
        8..=11 => Failure::password("wrong password, or no answer"),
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
    use crate::networks::get;

    fn device() -> Progress {
        Progress { has_device: true, ..Progress::default() }
    }

    #[test]
    fn a_wrong_password_needs_another_one() {
        let wrong = Some(Err(Failure::password("wrong password")));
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
        assert_eq!(device().connection(4, 2), Some(Ok(false)));
        let mut progress = device();
        assert_eq!(progress.device(110, 39), None);
        assert_eq!(progress.connection(4, 3), Some(Ok(false)));
        assert_eq!(Progress::default().connection(4, 2), Some(Ok(false)));
    }

    #[test]
    fn a_tunnel_reports_its_own_reason() {
        let result = Progress::default().connection(4, 10);
        assert_eq!(result, Some(Err(Failure::new("The server refused the login"))));
        assert_eq!(Progress::default().connection(2, 1), Some(Ok(true)));
    }

    #[test]
    fn a_new_network_with_an_account_checks_the_certificate() {
        let account = Account { id: "number", user: "ada@uni.example", domain: "uni.example" };
        let settings = account_settings(b"eduroam", account, Some("brett")).unwrap();
        let text = |group: &str, name: &str| get::<String>(&settings[group], name).unwrap();
        assert_eq!(text(ACCOUNT, "domain-suffix-match"), "uni.example");
        assert_eq!(get::<bool>(&settings[ACCOUNT], "system-ca-certs"), Some(true));
        assert_eq!(text(ACCOUNT, "identity"), "ada@uni.example");
        // The agent has the password until the connection works.
        assert_eq!(get::<u32>(&settings[ACCOUNT], "password-flags"), Some(NOT_SAVED));
        assert!(!settings[ACCOUNT].contains_key("password"));
        assert_eq!(text(SECURITY, "key-mgmt"), "wpa-eap");
        let users: Vec<String> = get(&settings["connection"], "permissions").unwrap();
        assert_eq!(users, ["user:brett:"]);
    }
}
