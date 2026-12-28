//! The drives. This program mounts a drive that the user plugs in, and requests the password of an encrypted one.
//!
//! The service `UDisks2` does the work, and it also decides which drives a desktop should mount by itself.

use std::collections::{HashMap, HashSet};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use futures::channel::mpsc::unbounded;
use futures::channel::oneshot;
use futures::future;
use futures::stream::{self, SelectAll, Stream, StreamExt};
use jamb_control::{Command, Sender};
use jamb_status::reason;
use zbus::message::Type;
use zbus::names::MemberName;
use zbus::{Connection, MatchRule, MessageStream, OwnedObjectPath, OwnedVariant, Variant};

use crate::bus::{OBJECTS, call};
use crate::keys::Keys;
use crate::notice::Notice;
use crate::talk::Talks;
use crate::wait::{background, unless, wait};
use crate::wire::{Answer, Field, Fields, Question, Secret, limited};

const NAME: &str = "org.freedesktop.UDisks2";
const PATH: &str = "/org/freedesktop/UDisks2";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const FILES: &str = "org.freedesktop.UDisks2.Filesystem";
const ENCRYPTED: &str = "org.freedesktop.UDisks2.Encrypted";

/// The path that means that there is no object.
const NONE: &str = "/";

/// A part of a drive that appears later than this is new because of a program, such as one that formats the drive.
const PLUGGED: Duration = Duration::from_secs(10);

/// The pause until the file system of an unlocked drive is there, and the most pauses.
const PAUSE: Duration = Duration::from_millis(200);
const PAUSES: usize = 15;

type Properties = HashMap<String, OwnedVariant>;
type Interfaces = HashMap<String, Properties>;
type Objects = HashMap<OwnedObjectPath, Interfaces>;

/// A part of a drive with files.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Volume {
    path: String,
    name: String,
    /// The size for the user, or an empty text.
    size: String,
    /// The number of an encrypted volume, by which the keyring knows it.
    encrypted: Option<String>,
    /// The time of the plugging in, in microseconds since 1970.
    plugged: u64,
}

/// The parts of the desktop with the compositor, which starts the file manager.
#[derive(Clone, Debug)]
struct Mounter {
    desk: Desk,
    compositor: Arc<Mutex<Sender>>,
}

#[derive(Debug)]
enum Event {
    Added(String),
    Removed(String),
    Locked(bool),
    /// The work for a volume has ended.
    Ended(String),
}

type Events = SelectAll<Pin<Box<dyn Stream<Item = Event> + Send>>>;

/// The parts of the desktop that the drives need.
#[derive(Clone, Debug)]
pub struct Desk {
    pub system: Connection,
    pub keys: Keys,
    pub talks: Talks,
}

/// Mounts the drives until the end of the session.
pub async fn run(desk: Desk) -> Result<()> {
    let (compositor, states) = jamb_control::connect().context("Could not find the compositor")?;
    // The state changes with each window, but the drives only need the lock.
    let (locks, locked) = unbounded();
    thread::spawn(move || {
        let mut last = None;
        for state in states.map_while(Result::ok) {
            if last.replace(state.locked) != Some(state.locked)
                && locks.unbounded_send(state.locked).is_err()
            {
                return;
            }
        }
    });
    let mounter = Mounter { desk, compositor: Arc::new(Mutex::new(compositor)) };
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(NAME)
        .path(PATH)
        .interface(OBJECTS)
        .build()?;
    let changes = MessageStream::for_match_rule(rule, &mounter.desk.system, None).await?;
    let changes =
        changes.filter_map(|message| future::ready(message.ok().and_then(|it| change(&it))));
    let mut events: Events =
        stream::select_all([locked.map(Event::Locked).boxed(), changes.boxed()]);
    let mut work: HashMap<String, oneshot::Sender<()>> = HashMap::new();
    // A drive that was there before the session gets no dialog and no notification.
    for volume in read(&mounter.desk.system).await {
        start(&mounter, volume, true, &mut work, &mut events);
    }
    let mut is_locked = false;
    let mut waiting: HashSet<String> = HashSet::new();
    while let Some(event) = events.next().await {
        match event {
            Event::Added(path) if is_locked => _ = waiting.insert(path),
            Event::Added(path) => {
                let mut volumes = read(&mounter.desk.system).await.into_iter();
                let volume = volumes.find(|volume| volume.path == path);
                if let Some(volume) = volume.filter(|volume| volume.is_plugged(SystemTime::now())) {
                    start(&mounter, volume, false, &mut work, &mut events);
                }
            }
            Event::Removed(path) => {
                waiting.remove(&path);
                work.remove(&path);
            }
            Event::Locked(locked) => {
                is_locked = locked;
                if !is_locked && !waiting.is_empty() {
                    let volumes = read(&mounter.desk.system).await.into_iter();
                    for volume in volumes.filter(|volume| waiting.contains(&volume.path)) {
                        start(&mounter, volume, false, &mut work, &mut events);
                    }
                    waiting.clear();
                }
            }
            Event::Ended(path) => {
                // The next work for the same volume can have begun already.
                if work.get(&path).is_some_and(oneshot::Sender::is_canceled) {
                    work.remove(&path);
                }
            }
        }
    }
    Ok(())
}

fn start(
    mounter: &Mounter,
    volume: Volume,
    is_quiet: bool,
    work: &mut HashMap<String, oneshot::Sender<()>>,
    events: &mut Events,
) {
    if work.contains_key(&volume.path) {
        return;
    }
    let (remove, removed) = oneshot::channel();
    work.insert(volume.path.clone(), remove);
    let mounter = mounter.clone();
    let task = async move {
        mounter.open(&volume, is_quiet, removed).await;
        Event::Ended(volume.path)
    };
    events.push(stream::once(task).boxed());
}

/// Returns the volumes that the desktop should mount. The service can be missing for a moment.
async fn read(bus: &Connection) -> Vec<Volume> {
    let objects = call(bus, (NAME, PATH, OBJECTS), "GetManagedObjects", &()).await;
    match objects {
        Ok(objects) => volumes(&objects),
        Err(error) => {
            eprintln!("Could not read the drives: {}", reason(&error));
            Vec::new()
        }
    }
}

/// Reads a signal with a new or a removed volume.
fn change(message: &zbus::Message) -> Option<Event> {
    let (header, body) = (message.header(), message.body());
    let is_volume = |name: &str| [FILES, ENCRYPTED].contains(&name);
    match header.member().map(MemberName::as_str)? {
        "InterfacesAdded" => {
            let (path, added): (OwnedObjectPath, Interfaces) = body.deserialize().ok()?;
            added.keys().any(|name| is_volume(name)).then(|| Event::Added(path.to_string()))
        }
        "InterfacesRemoved" => {
            let (path, removed): (OwnedObjectPath, Vec<String>) = body.deserialize().ok()?;
            removed.iter().any(|name| is_volume(name)).then(|| Event::Removed(path.to_string()))
        }
        _ => None,
    }
}

fn get<T: TryFrom<OwnedVariant>>(properties: &Properties, name: &str) -> Option<T> {
    T::try_from(properties.get(name)?.clone()).ok()
}

/// Returns the volume of an object if the desktop should mount it, and nothing has done so yet. Its drive can add the rest.
fn volume((path, interfaces): (&OwnedObjectPath, &Interfaces)) -> Option<Volume> {
    let block = interfaces.get(BLOCK)?;
    let is_set = |name: &str| get::<bool>(block, name).unwrap_or_default();
    // An unlocked volume belongs to the program that has unlocked it.
    let source = get::<OwnedObjectPath>(block, "CryptoBackingDevice");
    let is_unlocked = source.is_some_and(|path| path.as_str() != NONE);
    if !is_set("HintAuto") || is_set("HintIgnore") || is_unlocked {
        return None;
    }
    // The tables of the system have an entry with the options for it.
    let entries: Vec<(String, Properties)> = get(block, "Configuration").unwrap_or_default();
    if !entries.is_empty() {
        return None;
    }
    let encrypted = if let Some(encrypted) = interfaces.get(ENCRYPTED) {
        let open = get::<OwnedObjectPath>(encrypted, "CleartextDevice");
        let kind: String = get(block, "IdType").unwrap_or_default();
        let is_known = ["crypto_LUKS", "crypto_BITLK"].iter().any(|known| kind.starts_with(known));
        if !is_known || open.is_some_and(|path| path.as_str() != NONE) {
            return None;
        }
        Some(get(block, "IdUUID").unwrap_or_default())
    } else {
        let folders: Vec<Vec<u8>> = get(interfaces.get(FILES)?, "MountPoints").unwrap_or_default();
        if !folders.is_empty() {
            return None;
        }
        None
    };
    let label = ["IdLabel", "HintName"].iter().filter_map(|name| get::<String>(block, name));
    let name = label.map(|name| name.trim().to_owned()).find(|name| !name.is_empty());
    Some(Volume {
        path: path.to_string(),
        name: name.unwrap_or_default(),
        size: size(get(block, "Size").unwrap_or_default()),
        encrypted,
        plugged: 0,
    })
}

/// Returns the volumes that the desktop should mount.
fn volumes(objects: &Objects) -> Vec<Volume> {
    let mut volumes = Vec::new();
    for object in objects {
        let Some(mut volume) = volume(object) else {
            continue;
        };
        let drive = object.1.get(BLOCK).and_then(|block| get::<OwnedObjectPath>(block, "Drive"));
        let drive = drive.and_then(|path| objects.get(&path)?.get(DRIVE));
        if let Some(drive) = drive {
            volume.plugged = get(drive, "TimeMediaDetected").unwrap_or_default();
            if volume.name.is_empty() {
                let text = |name: &str| get::<String>(drive, name).unwrap_or_default();
                volume.name = format!("{} {}", text("Vendor").trim(), text("Model").trim());
            }
        }
        volume.name = Some(limited(volume.name.trim()))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Drive".into());
        volumes.push(volume);
    }
    volumes
}

/// Returns a size as the packages of drives show it.
fn size(bytes: u64) -> String {
    const UNITS: [(u64, &str); 4] =
        [(1_000_000_000_000, "TB"), (1_000_000_000, "GB"), (1_000_000, "MB"), (1_000, "kB")];
    let Some((unit, name)) = UNITS.iter().find(|(unit, _)| bytes >= *unit) else {
        return String::new();
    };
    let tenths = bytes.saturating_mul(10) / unit;
    if tenths >= 100 || tenths.is_multiple_of(10) {
        return format!("{} {name}", (tenths + 5) / 10);
    }
    format!("{}.{} {name}", tenths / 10, tenths % 10)
}

/// The end of the work for a volume that is not mounted.
#[derive(Debug, PartialEq, Eq)]
enum Stop {
    /// The user has refused.
    Refused,
    Failed(String),
}

impl From<zbus::Error> for Stop {
    fn from(error: zbus::Error) -> Self {
        Self::Failed(reason(&error))
    }
}

impl Volume {
    /// The volume has appeared together with its drive.
    fn is_plugged(&self, now: SystemTime) -> bool {
        let plugged = UNIX_EPOCH + Duration::from_micros(self.plugged);
        // A correction of the clock can move the plugging in into the future.
        now.duration_since(plugged).unwrap_or_else(|error| error.duration()) < PLUGGED
    }

    fn question(&self, warning: String) -> Question {
        let size = if self.size.is_empty() { String::new() } else { format!(" ({})", self.size) };
        Question::Fields(Fields {
            heading: "Unlock the drive".into(),
            text: format!("“{}”{size} is encrypted.", self.name),
            warning,
            items: vec![Field { label: "Password".into(), is_secret: true, ..Field::default() }],
            choices: vec!["Remember this password".into()],
            accept: "Unlock".into(),
            program: None,
        })
    }
}

impl Mounter {
    /// Mounts a volume, and shows the result until the user removes the drive.
    async fn open(&self, volume: &Volume, is_quiet: bool, mut removed: oneshot::Receiver<()>) {
        let Some(result) = unless(&mut removed, self.mount(volume, is_quiet)).await else {
            return;
        };
        let bus = &self.desk.keys.bus;
        let (folder, notice) = match result {
            Err(Stop::Refused) => return,
            Err(Stop::Failed(reason)) => {
                eprintln!("Could not mount {}: {reason}", volume.path);
                if is_quiet {
                    return;
                }
                let text = format!("The drive did not open: {reason}");
                (None, Notice::show(bus, &volume.name, &text, "").await)
            }
            Ok(_) if is_quiet => return,
            Ok(folder) => {
                let text = "The drive is ready. Click to open it.";
                (Some(folder), Notice::show(bus, &volume.name, text, "Open").await)
            }
        };
        let mut notice = match notice {
            Ok(notice) => notice,
            Err(error) => return eprintln!("Could not show a notification: {error}"),
        };
        match (unless(&mut removed, notice.is_clicked()).await, folder) {
            (None, _) => notice.close().await,
            (Some(true), Some(folder)) => self.show(&volume.name, folder),
            _ => {}
        }
    }

    /// Opens a folder in the file manager.
    fn show(&self, name: &str, folder: String) {
        let program = vec!["xdg-open".into(), folder];
        let command = Command::Start { app: "drive".into(), name: name.to_owned(), program };
        let mut compositor = self.compositor.lock().unwrap_or_else(PoisonError::into_inner);
        if let Err(error) = compositor.send(&command) {
            eprintln!("Could not open the folder of a drive: {error}");
        }
    }

    /// Mounts a volume, and returns its folder.
    async fn mount(&self, volume: &Volume, is_quiet: bool) -> Result<String, Stop> {
        let Some(id) = &volume.encrypted else {
            return self.mount_files(&volume.path).await;
        };
        let (path, new) = self.unlock(volume, id, is_quiet).await?;
        let result = self.mount_files(&path).await;
        if let Some(password) = new {
            // The keyring can need its own password first, so the drive does not wait for it.
            self.save(volume, id.clone(), password);
        }
        result
    }

    /// Unlocks a volume. The result is the path of the open one, and a password that the keyring should have.
    async fn unlock(
        &self,
        volume: &Volume,
        id: &str,
        is_quiet: bool,
    ) -> Result<(String, Option<Secret>), Stop> {
        let saved = self.desk.keys.find(&[("gvfs-luks-uuid", id)]).await.unwrap_or_else(|error| {
            eprintln!("Could not read the keyring: {}", reason(&error));
            Vec::new()
        });
        for (_, password) in saved {
            match self.try_password(&volume.path, &password).await {
                Ok(path) => return Ok((path, None)),
                Err(reason) => eprintln!("The saved password of a drive does not work: {reason}"),
            }
        }
        if is_quiet {
            return Err(Stop::Refused);
        }
        let talk = self.desk.talks.start();
        let mut warning = String::new();
        loop {
            let Ok(Answer::Fields { texts, chosen }) = talk.ask(volume.question(warning)).await
            else {
                return Err(Stop::Refused);
            };
            let password = texts.into_iter().next().unwrap_or_default();
            match self.try_password(&volume.path, &password).await {
                Ok(path) => {
                    let is_saved = chosen.first().is_some_and(|chosen| *chosen);
                    return Ok((path, is_saved.then_some(password)));
                }
                Err(reason) => warning = reason,
            }
        }
    }

    /// Returns the path of the open volume, or the reason why it is still closed.
    async fn try_password(&self, path: &str, password: &Secret) -> Result<String, String> {
        let body = (&password.0, options());
        let result: zbus::Result<OwnedObjectPath> =
            call(&self.desk.system, (NAME, path, ENCRYPTED), "Unlock", &body).await;
        result.map(|path| path.to_string()).map_err(|error| {
            let reason = reason(&error);
            if is_wrong(&reason) { "Wrong password".into() } else { limited(&reason) }
        })
    }

    async fn mount_files(&self, path: &str) -> Result<String, Stop> {
        for _ in 0..PAUSES {
            let result = call(&self.desk.system, (NAME, path, FILES), "Mount", &(options(),)).await;
            match result {
                Err(error) if is_missing(&error) => wait(PAUSE).await,
                result => return Ok(result?),
            }
        }
        Err(Stop::Failed("It has no file system that this computer knows".into()))
    }

    fn save(&self, volume: &Volume, id: String, password: Secret) {
        let (keys, name) = (self.desk.keys.clone(), volume.name.clone());
        let task = async move {
            let attributes =
                [("xdg:schema", "org.gnome.GVfs.Luks.Password"), ("gvfs-luks-uuid", &id)];
            let label = format!("Encryption passphrase for {name}");
            if let Err(error) = keys.save(&label, &attributes, &password).await {
                eprintln!("Could not save the password of a drive: {}", reason(&error));
            }
        };
        background(task);
    }
}

/// Returns the options of a call that must not open a dialog for the rights of an administrator.
fn options() -> HashMap<&'static str, Variant<'static>> {
    HashMap::from([("auth.no_user_interaction", Variant::from(true))])
}

/// Returns true if the service reports a wrong password. It uses a general error for this.
fn is_wrong(reason: &str) -> bool {
    const SIGNS: [&str; 4] = [
        "Incorrect passphrase",
        "No key available with this passphrase",
        "Operation not permitted",
        "Failed to activate device: Invalid argument",
    ];
    SIGNS.iter().any(|sign| reason.contains(sign))
}

/// Returns true if the object lacks a file system. It appears a moment after the drive opens.
fn is_missing(error: &zbus::Error) -> bool {
    let zbus::Error::MethodError(name, _, _) = error else {
        return false;
    };
    ["UnknownInterface", "UnknownMethod", "UnknownObject"]
        .iter()
        .any(|kind| name.as_str() == format!("org.freedesktop.DBus.Error.{kind}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const STICK: &str = "/org/freedesktop/UDisks2/drives/Stick";
    const PART: &str = "/org/freedesktop/UDisks2/block_devices/sdb1";

    fn path(path: &str) -> OwnedObjectPath {
        path.try_into().unwrap()
    }

    fn properties<const N: usize>(values: [(&str, Variant<'_>); N]) -> Properties {
        values.into_iter().map(|(name, it)| (name.into(), it.try_into().unwrap())).collect()
    }

    /// Returns a stick with one part. The other values replace those of the block device.
    fn stick<const N: usize>(
        kind: &str,
        details: Properties,
        other: [(&str, Variant<'_>); N],
    ) -> Objects {
        let mut block = properties([
            ("HintAuto", true.into()),
            ("HintIgnore", false.into()),
            ("CryptoBackingDevice", path(NONE).into()),
            ("Drive", path(STICK).into()),
            ("IdType", "crypto_LUKS".into()),
            ("IdUUID", "7-7".into()),
            ("IdLabel", "".into()),
            ("Size", 16_008_609_792_u64.into()),
        ]);
        block.extend(properties(other));
        let drive = properties([
            ("Vendor", "SanDisk".into()),
            ("Model", " Ultra ".into()),
            ("TimeMediaDetected", 5_000_000_u64.into()),
        ]);
        HashMap::from([
            (path(STICK), HashMap::from([(DRIVE.into(), drive)])),
            (path(PART), HashMap::from([(BLOCK.into(), block), (kind.into(), details)])),
        ])
    }

    fn mounted(folders: &[&[u8]]) -> Properties {
        let folders: Vec<Vec<u8>> = folders.iter().map(|folder| folder.to_vec()).collect();
        properties([("MountPoints", folders.into())])
    }

    #[test]
    fn a_plugged_drive_is_mounted() {
        let found = volumes(&stick(FILES, mounted(&[]), []));
        let expected = Volume {
            path: PART.into(),
            name: "SanDisk Ultra".into(),
            size: "16 GB".into(),
            encrypted: None,
            plugged: 5_000_000,
        };
        assert_eq!(found, [expected]);
        assert_eq!(
            volumes(&stick(FILES, mounted(&[]), [("IdLabel", "BACKUP".into())]))[0].name,
            "BACKUP"
        );
        let at = |seconds| UNIX_EPOCH + Duration::from_secs(seconds);
        assert!(found[0].is_plugged(at(6)));
        assert!(found[0].is_plugged(at(4)));
        // A program has formatted the drive.
        assert!(!found[0].is_plugged(at(60)));
    }

    #[test]
    fn a_drive_of_the_computer_stays_as_it_is() {
        let closed = || properties([("CleartextDevice", path(NONE).into())]);
        assert_eq!(volumes(&stick(ENCRYPTED, closed(), []))[0].encrypted, Some("7-7".into()));
        let open = properties([("CleartextDevice", path("/open").into())]);
        assert_eq!(volumes(&stick(ENCRYPTED, open, [])), []);
        assert_eq!(volumes(&stick(ENCRYPTED, closed(), [("IdType", "crypto_unknown".into())])), []);
        assert_eq!(volumes(&stick(FILES, mounted(&[b"/run/media\0"]), [])), []);
        for (name, value) in [
            ("HintAuto", Variant::from(false)),
            ("HintIgnore", true.into()),
            ("CryptoBackingDevice", path(PART).into()),
            ("Configuration", vec![("fstab", HashMap::<&str, Variant<'_>>::new())].into()),
        ] {
            assert_eq!(volumes(&stick(FILES, mounted(&[]), [(name, value)])), [], "{name}");
        }
    }

    #[test]
    fn a_size_is_short() {
        assert_eq!(size(0), "");
        assert_eq!(size(1_500_000_000), "1.5 GB");
        assert_eq!(size(2_000_398_934_016), "2 TB");
        assert_eq!(size(31_914_983_424), "32 GB");
        assert_eq!(size(209_715_200), "210 MB");
    }

    #[test]
    fn only_a_wrong_password_has_the_usual_warning() {
        assert!(is_wrong(
            "Error unlocking /dev/sdb1: Failed to activate device: Incorrect passphrase"
        ));
        assert!(!is_wrong("Error unlocking /dev/sdb1: Device or resource busy"));
    }
}
