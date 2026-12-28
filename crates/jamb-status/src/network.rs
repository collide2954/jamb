//! The network connection, which `NetworkManager` reports.

use std::thread;

use futures::StreamExt;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use zbus::connection::Builder;

use zbus::{Connection, MessageStream, OwnedObjectPath, OwnedVariant};

use crate::{changes, connect, property};

pub(crate) const PROGRAM: &str = "org.freedesktop.NetworkManager";
pub(crate) const PATH: &str = "/org/freedesktop/NetworkManager";
pub(crate) const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";

/// The types of a connection.
const WIRED: &str = "802-3-ethernet";
const WIRELESS: &str = "802-11-wireless";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Network {
    #[default]
    Disconnected,
    Connecting,
    Wired,
    /// The strength of the signal in percent.
    Wireless(u8),
    /// A phone or another device.
    Other,
}

pub fn watch() -> UnboundedReceiver<Network> {
    let (sender, receiver) = unbounded();
    thread::spawn(move || {
        // Without NetworkManager there is nothing to show.
        let _ = zbus::block_on(follow(&sender));
    });
    receiver
}

async fn follow(sender: &UnboundedSender<Network>) -> zbus::Result<()> {
    let connection = connect(Builder::system()).await?;
    let mut changes = MessageStream::for_match_rule(changes(PATH)?, &connection, None).await?;
    let mut last = None;
    loop {
        let state = read(&connection).await;
        // The service can start later, and until then there is nothing to show.
        if state.is_ok() || last.is_some() {
            let present = state.unwrap_or_default();
            if last != Some(present) && sender.unbounded_send(present).is_err() {
                return Ok(());
            }
            last = Some(present);
        }
        if changes.next().await.is_none() {
            return Ok(());
        }
    }
}

async fn read(connection: &Connection) -> zbus::Result<Network> {
    let state: u32 = property(connection, PROGRAM, PATH, PROGRAM, "State").await?;
    // The numbers are those of NMState.
    match state {
        40 => return Ok(Network::Connecting),
        50..=70 => {}
        _ => return Ok(Network::Disconnected),
    }
    let get = async |path: &str, name: &str| {
        property::<OwnedVariant>(connection, PROGRAM, path, ACTIVE, name).await
    };
    let mut primary: OwnedObjectPath =
        property(connection, PROGRAM, PATH, PROGRAM, "PrimaryConnection").await?;
    if primary.as_str() == "/" {
        return Ok(Network::Disconnected);
    }
    let mut kind = String::try_from(get(primary.as_str(), "Type").await?);
    if matches!(kind.as_deref(), Ok("vpn" | "wireguard" | "tun")) {
        // A tunnel goes through another connection, whose signal is the one to show.
        let active: Vec<OwnedObjectPath> =
            property(connection, PROGRAM, PATH, PROGRAM, "ActiveConnections").await?;
        for path in active {
            let other = String::try_from(get(path.as_str(), "Type").await?);
            let is_wired = other.as_deref() == Ok(WIRED);
            if is_wired || other.as_deref() == Ok(WIRELESS) {
                (primary, kind) = (path, other);
            }
            if is_wired {
                break;
            }
        }
    }
    match kind.as_deref() {
        Ok(WIRED) => return Ok(Network::Wired),
        Ok(WIRELESS) => {}
        _ => return Ok(Network::Other),
    }
    let point = OwnedObjectPath::try_from(get(primary.as_str(), "SpecificObject").await?);
    let point = point.map_err(|_| zbus::Error::InvalidReply)?;
    let interface = "org.freedesktop.NetworkManager.AccessPoint";
    // The access point can change between two calls.
    let strength = property(connection, PROGRAM, point.as_str(), interface, "Strength").await;
    Ok(Network::Wireless(strength.unwrap_or(0)))
}
