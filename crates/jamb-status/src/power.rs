//! The time that the battery lasts, and the power mode. `UPower` and the service for the modes report them.

use std::collections::HashMap;
use std::thread;
use std::time::Duration;

use futures::StreamExt;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use zbus::connection::Builder;
use zbus::{Connection, MessageStream, OwnedVariant, Variant};

use crate::{PROPERTIES, changes, connect, property};

const UPOWER: &str = "org.freedesktop.UPower";
const DEVICE: &str = "org.freedesktop.UPower.Device";
/// All batteries of the computer together.
const BATTERIES: &str = "/org/freedesktop/UPower/devices/DisplayDevice";

const PROFILES: &str = "org.freedesktop.UPower.PowerProfiles";
const PROFILES_PATH: &str = "/org/freedesktop/UPower/PowerProfiles";

/// The path above both services.
const ABOVE: &str = "/org/freedesktop/UPower";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Saver,
    Balanced,
    Performance,
}

impl Mode {
    pub const ALL: [Self; 3] = [Self::Saver, Self::Balanced, Self::Performance];

    /// The name of the mode in the service.
    const fn id(self) -> &'static str {
        match self {
            Self::Saver => "power-saver",
            Self::Balanced => "balanced",
            Self::Performance => "performance",
        }
    }

    fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.id() == id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Left {
    /// The time until the battery is empty.
    Empty(Duration),
    /// The time until it is full.
    Full(Duration),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Power {
    pub left: Option<Left>,
    /// The modes that this computer has.
    pub modes: Vec<Mode>,
    pub mode: Option<Mode>,
    pub limit: Option<Limit>,
}

/// The reason why the computer is slower than its mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Limit {
    Heat,
    /// The computer is on the lap of the user and must not get hot.
    Lap,
}

pub fn watch() -> UnboundedReceiver<Power> {
    let (sender, receiver) = unbounded();
    thread::spawn(move || {
        // Without a system bus there is nothing to show.
        let _ = zbus::block_on(follow(&sender));
    });
    receiver
}

async fn follow(sender: &UnboundedSender<Power>) -> zbus::Result<()> {
    let connection = connect(Builder::system()).await?;
    let mut changes = MessageStream::for_match_rule(changes(ABOVE)?, &connection, None).await?;
    let mut last = None;
    loop {
        let present = read(&connection).await;
        if last.as_ref() != Some(&present) && sender.unbounded_send(present.clone()).is_err() {
            return Ok(());
        }
        last = Some(present);
        if changes.next().await.is_none() {
            return Ok(());
        }
    }
}

async fn read(connection: &Connection) -> Power {
    let mut power = Power { left: read_left(connection).await.unwrap_or(None), ..Power::default() };
    if let Ok((modes, mode, limit)) = read_modes(connection).await {
        power.modes = Mode::ALL.into_iter().filter(|mode| modes.contains(mode)).collect();
        power.mode = Mode::from_id(&mode);
        power.limit = match limit.as_str() {
            "lap-detected" => Some(Limit::Lap),
            "high-operating-temperature" => Some(Limit::Heat),
            _ => None,
        };
    }
    power
}

async fn read_left(connection: &Connection) -> zbus::Result<Option<Left>> {
    let seconds = async |name: &str| {
        let seconds: i64 = property(connection, UPOWER, BATTERIES, DEVICE, name).await?;
        // The service reports 0 until it knows the time.
        let seconds = u64::try_from(seconds).ok().filter(|seconds| *seconds > 0);
        Ok::<_, zbus::Error>(seconds.map(Duration::from_secs))
    };
    Ok(match seconds("TimeToEmpty").await? {
        Some(time) => Some(Left::Empty(time)),
        None => seconds("TimeToFull").await?.map(Left::Full),
    })
}

/// Reads the modes, the present one, and the reason for a limit.
async fn read_modes(connection: &Connection) -> zbus::Result<(Vec<Mode>, String, String)> {
    let get = async |name| {
        property::<OwnedVariant>(connection, PROFILES, PROFILES_PATH, PROFILES, name).await
    };
    let text = |value: OwnedVariant| String::try_from(value).map_err(|_| zbus::Error::InvalidReply);
    let modes = Vec::<HashMap<String, OwnedVariant>>::try_from(get("Profiles").await?);
    let modes = modes
        .map_err(|_| zbus::Error::InvalidReply)?
        .into_iter()
        .filter_map(|mut mode| Mode::from_id(&String::try_from(mode.remove("Profile")?).ok()?));
    let modes = modes.collect();
    let limit = get("PerformanceDegraded").await.and_then(text).unwrap_or_default();
    Ok((modes, text(get("ActiveProfile").await?)?, limit))
}

/// Changes the mode until the next change or restart.
pub fn set_mode(mode: Mode) -> zbus::Result<()> {
    zbus::block_on(async {
        let connection = connect(Builder::system()).await?;
        let body = (PROFILES, "ActiveProfile", Variant::from(mode.id()));
        let properties = Some(PROPERTIES);
        connection.call_method(Some(PROFILES), PROFILES_PATH, properties, "Set", &body).await?;
        Ok(())
    })
}
