//! The networks in range, the cables and the saved tunnels, which `NetworkManager` reports.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::thread;
use std::time::Duration;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures::{FutureExt, StreamExt};
use zbus::connection::Builder;
use zbus::{Connection, MatchRule, MessageStream, OwnedObjectPath, OwnedVariant, message};

use crate::network::{ACTIVE, PATH, PROGRAM};
use crate::{OBJECTS, connect};

/// The object above all others of the program.
const ABOVE: &str = "/org/freedesktop";

pub(crate) const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
pub(crate) const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
pub(crate) const PROFILE: &str = "org.freedesktop.NetworkManager.Settings.Connection";

/// The time in which more changes can follow the first one, so that one report is enough for all of them.
const PAUSE: Duration = Duration::from_millis(80);

/// The time between two searches for networks.
const SEARCH: Duration = Duration::from_secs(10);

/// The page that opens the login of a network, if the program does not name one.
const PAGE: &str = "http://nmcheck.gnome.org";

pub type Properties = HashMap<String, OwnedVariant>;
/// The settings of a connection, in groups.
pub type Settings = HashMap<String, Properties>;
pub(crate) type Objects = HashMap<OwnedObjectPath, HashMap<String, Properties>>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Networks {
    /// The state is empty without a Wi-Fi device.
    pub wifi: Option<Wifi>,
    /// The network devices with a cable.
    pub cables: Vec<Cable>,
    /// The saved connections to a virtual private network.
    pub tunnels: Vec<Tunnel>,
    /// The address of a page, if the network needs a login in the browser.
    pub page: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Wifi {
    pub is_on: bool,
    /// A switch or a key of the computer has turned the radio off.
    pub is_blocked: bool,
    pub points: Vec<Point>,
}

/// A Wi-Fi network, which can have more than one access point.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Point {
    /// A number that stays the same while the network is in range.
    pub id: u64,
    pub name: String,
    /// The name as bytes, which can have any encoding.
    pub ssid: Vec<u8>,
    /// The strength of the signal in percent.
    pub strength: u8,
    pub security: Security,
    pub link: Link,
    /// The saved connection to this network.
    pub profile: Option<OwnedObjectPath>,
    pub device: OwnedObjectPath,
    /// The access point with the best signal.
    pub path: OwnedObjectPath,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Security {
    Open,
    /// The network encrypts without a password.
    Encrypted,
    Password,
    /// A password for the third version of Wi-Fi Protected Access (WPA) only.
    NewPassword,
    /// An account with a name, as in a company or a university.
    Account,
    /// A certificate of the user instead of a password.
    Certificate,
    /// A method that is not safe, and that Fedora does not support.
    Old,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Link {
    #[default]
    Off,
    /// The connection starts. The path is that of the active connection.
    Starts(OwnedObjectPath),
    On(OwnedObjectPath),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cable {
    pub id: u64,
    /// The name of the device, such as `enp0s31f6`.
    pub name: String,
    pub link: Link,
    pub device: OwnedObjectPath,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tunnel {
    pub id: u64,
    pub name: String,
    pub link: Link,
    pub profile: OwnedObjectPath,
}

/// A saved connection.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Profile {
    path: OwnedObjectPath,
    name: String,
    kind: String,
    ssid: Vec<u8>,
    security: Security,
    /// The time of the last use, in seconds.
    used: u64,
}

pub fn watch() -> UnboundedReceiver<Networks> {
    let (sender, receiver) = unbounded();
    let searcher = sender.clone();
    thread::spawn(move || {
        // Without NetworkManager there is nothing to show.
        let _ = zbus::block_on(follow(&sender));
        let _ = sender.unbounded_send(Networks::default());
    });
    thread::spawn(move || {
        while !searcher.is_closed() {
            let _ = zbus::block_on(search());
            thread::sleep(SEARCH);
        }
    });
    receiver
}

async fn follow(sender: &UnboundedSender<Networks>) -> zbus::Result<()> {
    let connection = connect(Builder::system()).await?;
    let rule = MatchRule::builder()
        .msg_type(message::Type::Signal)
        .sender(PROGRAM)
        .path_namespace(ABOVE)
        .build()?;
    let mut events = MessageStream::for_match_rule(rule, &connection, None).await?;
    let mut profiles = Vec::new();
    let mut known: HashSet<OwnedObjectPath> = HashSet::new();
    let mut is_old = true;
    let mut last = None;
    loop {
        let objects = read_objects(&connection).await?;
        let saved = objects.iter().filter(|(_, object)| object.contains_key(PROFILE));
        let saved: HashSet<OwnedObjectPath> = saved.map(|(path, _)| path.clone()).collect();
        if is_old || saved != known {
            profiles = read_profiles(&connection, &saved).await;
            known = saved;
        }
        let present = networks(&objects, &profiles);
        if last.as_ref() != Some(&present) && sender.unbounded_send(present.clone()).is_err() {
            return Ok(());
        }
        last = Some(present);
        let Some(mut event) = events.next().await else {
            return Ok(());
        };
        thread::sleep(PAUSE);
        is_old = false;
        loop {
            let message = event?;
            let header = message.header();
            is_old |= header.path().is_some_and(|path| path.as_str().starts_with(SETTINGS_PATH));
            match events.next().now_or_never() {
                Some(Some(next)) => event = next,
                Some(None) => return Ok(()),
                None => break,
            }
        }
    }
}

/// Searches for networks. The program refuses this after a search that has just ended.
async fn search() -> zbus::Result<()> {
    let connection = connect(Builder::system()).await?;
    let objects = read_objects(&connection).await?;
    for (path, _) in objects.iter().filter(|(_, object)| object.contains_key(WIRELESS)) {
        let options = Properties::new();
        connection
            .call_method(Some(PROGRAM), path, Some(WIRELESS), "RequestScan", &(options,))
            .await?;
    }
    Ok(())
}

async fn read_objects(connection: &Connection) -> zbus::Result<Objects> {
    let reply = connection
        .call_method(Some(PROGRAM), ABOVE, Some(OBJECTS), "GetManagedObjects", &())
        .await?;
    reply.body().deserialize()
}

async fn read_profiles(connection: &Connection, paths: &HashSet<OwnedObjectPath>) -> Vec<Profile> {
    let mut profiles = Vec::new();
    for path in paths {
        // Another program can delete a connection between two calls.
        if let Ok(settings) = read_settings(connection, path).await {
            profiles.extend(profile(path.clone(), &settings));
        }
    }
    profiles
}

/// Reads the settings of a saved connection, without its passwords.
pub async fn read_settings(
    connection: &Connection,
    path: &OwnedObjectPath,
) -> zbus::Result<Settings> {
    let reply =
        connection.call_method(Some(PROGRAM), path, Some(PROFILE), "GetSettings", &()).await?;
    reply.body().deserialize()
}

/// Returns a property, or nothing if it is missing or has another type.
pub fn get<T: TryFrom<OwnedVariant>>(properties: &Properties, name: &str) -> Option<T> {
    T::try_from(properties.get(name)?.clone()).ok()
}

fn profile(path: OwnedObjectPath, settings: &Settings) -> Option<Profile> {
    let general = settings.get("connection")?;
    let wireless = settings.get("802-11-wireless");
    let method: Option<String> =
        settings.get("802-11-wireless-security").and_then(|it| get(it, "key-mgmt"));
    Some(Profile {
        path,
        name: get(general, "id")?,
        kind: get(general, "type")?,
        ssid: wireless.and_then(|it| get(it, "ssid")).unwrap_or_default(),
        security: match method.as_deref() {
            None => Security::Open,
            Some("owe") => Security::Encrypted,
            Some("wpa-psk") => Security::Password,
            Some("sae") => Security::NewPassword,
            Some("wpa-eap") => Security::Account,
            Some("wpa-eap-suite-b-192") => Security::Certificate,
            Some(_) => Security::Old,
        },
        used: get(general, "timestamp").unwrap_or(0),
    })
}

fn networks(objects: &Objects, profiles: &[Profile]) -> Networks {
    let empty = Properties::new();
    let root = objects.iter().find(|(path, _)| path.as_str() == PATH);
    let manager = root.and_then(|(_, object)| object.get(PROGRAM)).unwrap_or(&empty);
    let mut devices: Vec<(&OwnedObjectPath, &Properties, Option<&Properties>)> = objects
        .iter()
        .filter_map(|(path, object)| Some((path, object.get(DEVICE)?, object.get(WIRELESS))))
        .collect();
    devices.sort_by_key(|(path, ..)| path.as_str());

    let wifi = devices.iter().find_map(|(path, _, wireless)| Some((*path, (*wireless)?)));
    let wifi = wifi.map(|(path, wireless)| Wifi {
        is_on: get(manager, "WirelessEnabled").unwrap_or(false),
        is_blocked: !get(manager, "WirelessHardwareEnabled").unwrap_or(true),
        points: points(path, wireless, objects, profiles),
    });
    let cables = devices.iter().filter_map(|(path, device, _)| cable(path, device, objects));
    let mut tunnels: Vec<Tunnel> = profiles
        .iter()
        .filter(|profile| matches!(profile.kind.as_str(), "vpn" | "wireguard"))
        .map(|profile| Tunnel {
            id: number(profile.path.as_str()),
            name: profile.name.clone(),
            link: link(objects, |active| get(active, "Connection").as_ref() == Some(&profile.path)),
            profile: profile.path.clone(),
        })
        .collect();
    tunnels.sort_by_cached_key(|tunnel| (tunnel.name.to_lowercase(), tunnel.id));

    // The number is that of NMConnectivityState for a network with a login page.
    let needs_login = get(manager, "Connectivity") == Some(2_u32);
    let page: Option<String> = get(manager, "ConnectivityCheckUri");
    let page = page.filter(|page| page.starts_with("http://") || page.starts_with("https://"));
    Networks {
        wifi,
        cables: cables.collect(),
        tunnels,
        page: needs_login.then(|| page.unwrap_or_else(|| PAGE.into())),
    }
}

fn number(value: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// Returns the state of the active connection that fits.
fn link(objects: &Objects, fits: impl Fn(&Properties) -> bool) -> Link {
    let links = objects.iter().filter_map(|(path, object)| {
        let active = object.get(ACTIVE)?;
        // The numbers are those of NMActiveConnectionState.
        match get::<u32>(active, "State")? {
            1 if fits(active) => Some(Link::Starts(path.clone())),
            2 if fits(active) => Some(Link::On(path.clone())),
            _ => None,
        }
    });
    links.max_by_key(|link| matches!(link, Link::On(_))).unwrap_or_default()
}

fn cable(path: &OwnedObjectPath, device: &Properties, objects: &Objects) -> Option<Cable> {
    let kind: u32 = get(device, "DeviceType")?;
    let state: u32 = get(device, "State")?;
    // The numbers are those of NMDeviceType and NMDeviceState. A lower state means no cable.
    if kind != 1 || state < 30 {
        return None;
    }
    let is_here = |active: &Properties| {
        get::<Vec<OwnedObjectPath>>(active, "Devices").is_some_and(|all| all.contains(path))
    };
    let name: String = get(device, "Interface")?;
    Some(Cable { id: number(&name), name, link: link(objects, is_here), device: path.clone() })
}

/// Returns the networks in range. The connected one is first, and the saved ones are above the others.
fn points(
    device: &OwnedObjectPath,
    wireless: &Properties,
    objects: &Objects,
    profiles: &[Profile],
) -> Vec<Point> {
    let paths: Vec<OwnedObjectPath> = get(wireless, "AccessPoints").unwrap_or_default();
    let mut networks: BTreeMap<(Vec<u8>, Security), Point> = BTreeMap::new();
    for path in paths {
        let Some(properties) = objects.get(&path).and_then(|object| object.get(POINT)) else {
            continue;
        };
        let ssid: Vec<u8> = get(properties, "Ssid").unwrap_or_default();
        // The name of a hidden network is empty.
        if ssid.iter().all(|byte| *byte == 0) {
            continue;
        }
        let strength = get(properties, "Strength").unwrap_or(0);
        let security = security(properties);
        let key = (ssid.clone(), security);
        if networks.get(&key).is_some_and(|other| other.strength >= strength) {
            continue;
        }
        let profile = profiles
            .iter()
            .filter(|profile| profile.ssid == ssid && fits(profile.security, security))
            .max_by_key(|profile| profile.used)
            .map(|profile| profile.path.clone());
        let connects = |active: &Properties| {
            let present: Option<OwnedObjectPath> = get(active, "Connection");
            let present = profiles.iter().find(|profile| Some(&profile.path) == present.as_ref());
            present.is_some_and(|it| it.ssid == ssid && fits(it.security, security))
        };
        let point = Point {
            id: number(&key),
            name: String::from_utf8_lossy(&ssid).trim().to_owned(),
            strength,
            security,
            link: link(objects, connects),
            profile,
            device: device.clone(),
            path,
            ssid,
        };
        networks.insert(key, point);
    }
    let mut points: Vec<Point> = networks.into_values().collect();
    // The strength changes all the time, so networks with the same icon are in the order of their names.
    points.sort_by_cached_key(|point| {
        let is_off = point.link == Link::Off;
        (
            is_off,
            point.profile.is_none(),
            3 - point.strength.min(99) / 25,
            point.name.to_lowercase(),
        )
    });
    points
}

fn fits(profile: Security, network: Security) -> bool {
    // The access point of a network with a password can accept the old and the new method.
    let password = [Security::Password, Security::NewPassword];
    // It can also accept both methods for a company.
    let company = [Security::Account, Security::Certificate];
    let has_both = |group: [Security; 2]| group.contains(&profile) && group.contains(&network);
    profile == network || has_both(password) || has_both(company)
}

fn security(point: &Properties) -> Security {
    let flags = |name| get::<u32>(point, name).unwrap_or(0);
    let methods = flags("WpaFlags") | flags("RsnFlags");
    // The numbers are those of NM80211ApSecurityFlags and NM80211ApFlags.
    match methods {
        _ if methods & 0x200 != 0 => Security::Account,
        _ if methods & 0x2000 != 0 => Security::Certificate,
        _ if methods & 0x100 != 0 => Security::Password,
        _ if methods & 0x400 != 0 => Security::NewPassword,
        _ if methods & 0x800 != 0 => Security::Encrypted,
        _ if flags("Flags") & 1 != 0 => Security::Old,
        _ => Security::Open,
    }
}

#[cfg(test)]
mod tests {
    use zbus::Variant;

    use super::*;

    const RADIO: &str = "/org/freedesktop/NetworkManager/Devices/3";

    fn path(value: &str) -> OwnedObjectPath {
        value.try_into().unwrap()
    }

    fn properties<const N: usize>(values: [(&str, Variant<'_>); N]) -> Properties {
        let owned = |(name, value): (&str, Variant<'_>)| (name.into(), value.try_into().unwrap());
        values.into_iter().map(owned).collect()
    }

    /// The access points have the name, the strength, and the flags for the security.
    fn objects(points: &[(&str, u8, u32)]) -> Objects {
        let paths: Vec<OwnedObjectPath> =
            (0..points.len()).map(|index| path(&format!("/point/{index}"))).collect();
        let mut objects = Objects::new();
        for (path, (name, strength, methods)) in paths.iter().zip(points) {
            let point = properties([
                ("Ssid", name.as_bytes().to_vec().into()),
                ("Strength", (*strength).into()),
                ("Flags", u32::from(*methods != 0).into()),
                ("WpaFlags", 0_u32.into()),
                ("RsnFlags", (methods & !1).into()),
            ]);
            objects.insert(path.clone(), HashMap::from([(POINT.into(), point)]));
        }
        let device = properties([("DeviceType", 2_u32.into()), ("State", 30_u32.into())]);
        let wireless = properties([("AccessPoints", paths.into())]);
        let radio = HashMap::from([(DEVICE.into(), device), (WIRELESS.into(), wireless)]);
        objects.insert(path(RADIO), radio);
        let manager = properties([("WirelessEnabled", true.into())]);
        objects.insert(path(PATH), HashMap::from([(PROGRAM.into(), manager)]));
        objects
    }

    fn saved(number: u8, name: &str, method: Option<&str>) -> Profile {
        let general = properties([("id", name.into()), ("type", "802-11-wireless".into())]);
        let wireless = properties([("ssid", name.as_bytes().to_vec().into())]);
        let mut settings =
            HashMap::from([("connection".into(), general), ("802-11-wireless".into(), wireless)]);
        if let Some(method) = method {
            let security = properties([("key-mgmt", method.into())]);
            settings.insert("802-11-wireless-security".into(), security);
        }
        profile(path(&format!("/profile/{number}")), &settings).unwrap()
    }

    fn activate(objects: &mut Objects, profile: &Profile, state: u32) -> OwnedObjectPath {
        let active = properties([
            ("Connection", profile.path.clone().into()),
            ("State", state.into()),
            ("Devices", vec![path(RADIO)].into()),
        ]);
        let place = path("/active/1");
        objects.insert(place.clone(), HashMap::from([(ACTIVE.into(), active)]));
        place
    }

    fn names(networks: &Networks) -> Vec<&str> {
        networks.wifi.as_ref().unwrap().points.iter().map(|point| point.name.as_str()).collect()
    }

    #[test]
    fn the_connected_and_the_saved_networks_come_first() {
        let mut objects = objects(&[
            ("Strong", 90, 0x100),
            ("Here", 20, 0x100),
            ("Known", 40, 0x100),
            ("beta", 60, 0),
            ("Alpha", 55, 0),
            ("", 99, 0),
        ]);
        let here = saved(1, "Here", Some("wpa-psk"));
        let profiles = [here.clone(), saved(2, "Known", Some("wpa-psk"))];
        let active = activate(&mut objects, &here, 2);
        let networks = networks(&objects, &profiles);
        assert_eq!(names(&networks), ["Here", "Known", "Strong", "Alpha", "beta"]);
        let first = &networks.wifi.unwrap().points[0];
        assert_eq!(first.link, Link::On(active));
        assert_eq!(first.profile, Some(here.path));
    }

    #[test]
    fn access_points_of_the_same_network_are_one_row_with_the_best_signal() {
        let objects = objects(&[("Home", 40, 0x100), ("Home", 80, 0x100), ("Home", 60, 0x500)]);
        let networks = networks(&objects, &[]);
        let points = networks.wifi.unwrap().points;
        assert_eq!(points.len(), 1);
        assert_eq!((points[0].strength, points[0].path.as_str()), (80, "/point/1"));
    }

    #[test]
    fn an_open_network_with_a_known_name_does_not_use_the_saved_password() {
        let objects = objects(&[("Home", 80, 0), ("Home", 40, 0x400)]);
        let networks = networks(&objects, &[saved(1, "Home", Some("wpa-psk"))]);
        let points = networks.wifi.unwrap().points;
        let found: Vec<_> = points.iter().map(|it| (it.security, it.profile.is_some())).collect();
        assert_eq!(found, [(Security::NewPassword, true), (Security::Open, false)]);
    }

    #[test]
    fn the_flags_show_the_security() {
        for (methods, expected) in [
            (0, Security::Open),
            (1, Security::Old),
            (0x100, Security::Password),
            (0x500, Security::Password),
            (0x400, Security::NewPassword),
            (0x800, Security::Encrypted),
            (0x200, Security::Account),
            (0x2000, Security::Certificate),
        ] {
            let networks = networks(&objects(&[("Name", 50, methods)]), &[]);
            assert_eq!(networks.wifi.unwrap().points[0].security, expected, "{methods:x}");
        }
    }

    #[test]
    fn a_cable_appears_only_when_it_is_in_the_computer() {
        for (state, expected) in [(20_u32, 0), (30, 1), (100, 1)] {
            let mut objects = objects(&[]);
            let device = properties([
                ("DeviceType", 1_u32.into()),
                ("State", state.into()),
                ("Interface", "enp0s31f6".into()),
            ]);
            objects.insert(path("/device/2"), HashMap::from([(DEVICE.into(), device)]));
            assert_eq!(networks(&objects, &[]).cables.len(), expected, "{state}");
        }
    }

    #[test]
    fn a_login_page_needs_an_address_of_the_web() {
        for (state, address, expected) in [
            (4_u32, "http://example.org", None),
            (2, "http://example.org", Some("http://example.org")),
            (2, "file:///etc/passwd", Some(PAGE)),
            (2, "", Some(PAGE)),
        ] {
            let mut objects = objects(&[]);
            let manager = objects.get_mut(&path(PATH)).unwrap().get_mut(PROGRAM).unwrap();
            manager.extend(properties([
                ("Connectivity", state.into()),
                ("ConnectivityCheckUri", address.into()),
            ]));
            assert_eq!(networks(&objects, &[]).page.as_deref(), expected);
        }
    }
}
