//! The Bluetooth devices, which the service `BlueZ` reports.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::thread;
use std::time::Duration;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures::{FutureExt, StreamExt, stream};
use zbus::connection::Builder;
use zbus::{Connection, MatchRule, MessageStream, OwnedObjectPath, message};

use crate::networks::{Objects, get};
use crate::radio::{self, Radio};
use crate::{OBJECTS, connect, follow_again, is_late};

pub(crate) const PROGRAM: &str = "org.bluez";
pub(crate) const ADAPTER: &str = "org.bluez.Adapter1";
pub(crate) const DEVICE: &str = "org.bluez.Device1";
const BATTERY: &str = "org.bluez.Battery1";

/// The time in which more changes can follow the first one. A search causes many of them.
const PAUSE: Duration = Duration::from_millis(150);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bluetooth {
    /// The state is empty on a computer without Bluetooth.
    pub switch: Option<Switch>,
    pub devices: Vec<Device>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Switch {
    pub is_on: bool,
    /// A switch or a key of the computer has turned the radio off.
    pub is_blocked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    /// A number that stays the same while the service knows the device.
    pub id: u64,
    pub name: String,
    pub kind: Kind,
    /// The battery in percent.
    pub battery: Option<u8>,
    /// The device is not new for this computer.
    pub is_paired: bool,
    pub is_connected: bool,
    pub path: OwnedObjectPath,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    Headphones,
    Speaker,
    Keyboard,
    Mouse,
    Gamepad,
    Tablet,
    Phone,
    Computer,
    Printer,
    Camera,
    #[default]
    Other,
}

/// Returns true for a computer with a Bluetooth radio, also before its service has answered.
pub fn exists() -> bool {
    radio::exists()
}

pub fn watch() -> UnboundedReceiver<Bluetooth> {
    let (sender, receiver) = unbounded();
    thread::spawn(move || {
        follow_again(&sender, || zbus::block_on(follow(&sender)));
    });
    receiver
}

async fn follow(sender: &UnboundedSender<Bluetooth>) -> zbus::Result<()> {
    let connection = connect(Builder::system()).await?;
    let rule = MatchRule::builder().msg_type(message::Type::Signal).sender(PROGRAM).build()?;
    let events = MessageStream::for_match_rule(rule, &connection, None).await?;
    let mut events = stream::select(events.map(|_| None), radio::watch().map(Some));
    let mut radio = Radio { exists: exists(), is_blocked: false };
    let mut last = None;
    loop {
        // The service runs only on a computer with an adapter, and it can start later.
        let objects = match read_objects(&connection).await {
            Err(error) if is_late(&error) => return Err(error),
            objects => objects.unwrap_or_default(),
        };
        let present = bluetooth(&objects, radio);
        if last.as_ref() != Some(&present) && sender.unbounded_send(present.clone()).is_err() {
            return Ok(());
        }
        last = Some(present);
        let Some(first) = events.next().await else {
            return Ok(());
        };
        radio = first.unwrap_or(radio);
        thread::sleep(PAUSE);
        while let Some(Some(event)) = events.next().now_or_never() {
            radio = event.unwrap_or(radio);
        }
    }
}

pub(crate) async fn read_objects(connection: &Connection) -> zbus::Result<Objects> {
    let method = "GetManagedObjects";
    let reply = connection.call_method(Some(PROGRAM), "/", Some(OBJECTS), method, &()).await?;
    reply.body().deserialize()
}

/// Returns the path of the first adapter.
pub(crate) fn adapter(objects: &Objects) -> Option<&OwnedObjectPath> {
    let adapters = objects.iter().filter(|(_, object)| object.contains_key(ADAPTER));
    adapters.map(|(path, _)| path).min_by_key(|path| path.as_str())
}

fn bluetooth(objects: &Objects, radio: Radio) -> Bluetooth {
    let adapter = adapter(objects);
    let is_on = adapter.is_some_and(|path| get(&objects[path][ADAPTER], "Powered") == Some(true));
    let is_here = adapter.is_some() || radio.exists;
    let mut devices: Vec<Device> = objects
        .iter()
        .filter_map(|(path, object)| {
            let device = object.get(DEVICE)?;
            // Without a name, the service has only the address of the device.
            get::<String>(device, "Name")?;
            let mut hasher = DefaultHasher::new();
            path.as_str().hash(&mut hasher);
            Some(Device {
                id: hasher.finish(),
                name: get(device, "Alias")?,
                kind: get::<String>(device, "Icon").as_deref().map_or_default(kind),
                battery: object.get(BATTERY).and_then(|battery| get(battery, "Percentage")),
                is_paired: get(device, "Paired")?,
                is_connected: get(device, "Connected")?,
                path: path.clone(),
            })
        })
        .collect();
    devices.sort_by_cached_key(|it| (!it.is_connected, it.name.to_lowercase(), it.id));
    Bluetooth {
        switch: is_here.then_some(Switch { is_on, is_blocked: radio.is_blocked }),
        devices: if is_on { devices } else { Vec::new() },
    }
}

/// Returns the kind for the name of an icon of the service.
fn kind(icon: &str) -> Kind {
    match icon {
        "audio-headphones" | "audio-headset" => Kind::Headphones,
        "audio-card" | "multimedia-player" => Kind::Speaker,
        "input-keyboard" => Kind::Keyboard,
        "input-mouse" => Kind::Mouse,
        "input-gaming" => Kind::Gamepad,
        "input-tablet" => Kind::Tablet,
        "phone" | "modem" => Kind::Phone,
        "computer" => Kind::Computer,
        "printer" => Kind::Printer,
        "camera-photo" | "camera-video" => Kind::Camera,
        _ => Kind::Other,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::networks::Properties;

    const HERE: Radio = Radio { exists: true, is_blocked: false };

    fn path(value: &str) -> OwnedObjectPath {
        value.try_into().unwrap()
    }

    fn objects(is_on: bool) -> Objects {
        let adapter = Properties::from([("Powered".into(), is_on.into())]);
        Objects::from([(path("/hci0"), HashMap::from([(ADAPTER.into(), adapter)]))])
    }

    fn add(objects: &mut Objects, name: Option<&str>, is_connected: bool, battery: Option<u8>) {
        let text = |value: &str| zbus::Variant::from(value).try_into().unwrap();
        let mut device = Properties::from([
            ("Alias".into(), text(name.unwrap_or("00-11-22-33-44-55"))),
            ("Icon".into(), text("audio-headset")),
            ("Paired".into(), true.into()),
            ("Connected".into(), is_connected.into()),
        ]);
        device.extend(name.map(|name| ("Name".into(), text(name))));
        let mut object = HashMap::from([(DEVICE.into(), device)]);
        let battery = battery.map(|it| Properties::from([("Percentage".into(), it.into())]));
        object.extend(battery.map(|battery| (BATTERY.into(), battery)));
        objects.insert(path(&format!("/hci0/dev_{}", objects.len())), object);
    }

    #[test]
    fn the_connected_devices_come_first_and_have_a_name() {
        let mut objects = objects(true);
        add(&mut objects, Some("beta"), false, None);
        add(&mut objects, Some("Alpha"), false, None);
        add(&mut objects, None, false, None);
        add(&mut objects, Some("Zeta"), true, Some(80));
        let devices = bluetooth(&objects, HERE).devices;
        let found: Vec<_> = devices.iter().map(|it| (&*it.name, it.battery)).collect();
        assert_eq!(found, [("Zeta", Some(80)), ("Alpha", None), ("beta", None)]);
        assert_eq!(devices[0].kind, Kind::Headphones);
    }

    #[test]
    fn the_switch_stays_while_the_adapter_is_gone() {
        let gone = bluetooth(&Objects::new(), HERE);
        assert_eq!(gone.switch, Some(Switch { is_on: false, is_blocked: false }));
        assert_eq!(bluetooth(&Objects::new(), Radio::default()), Bluetooth::default());
        let on = bluetooth(&objects(true), Radio::default());
        assert_eq!(on.switch, Some(Switch { is_on: true, is_blocked: false }));
    }

    #[test]
    fn an_adapter_without_power_lists_no_devices() {
        let mut objects = objects(false);
        add(&mut objects, Some("Alpha"), false, None);
        assert_eq!(bluetooth(&objects, HERE).devices, []);
    }
}
