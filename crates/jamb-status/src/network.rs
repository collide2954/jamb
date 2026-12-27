//! The network connection, which `NetworkManager` reports.

use std::thread;

use futures::StreamExt;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use zbus::connection::Builder;

use zbus::{Connection, MessageStream, OwnedObjectPath};

use crate::{changes, connect, property};

const PROGRAM: &str = "org.freedesktop.NetworkManager";
const PATH: &str = "/org/freedesktop/NetworkManager";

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
        let present = read(&connection).await.unwrap_or_default();
        if last != Some(present) && sender.unbounded_send(present).is_err() {
            return Ok(());
        }
        last = Some(present);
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
    let kind: String =
        property(connection, PROGRAM, PATH, PROGRAM, "PrimaryConnectionType").await?;
    match kind.as_str() {
        "802-3-ethernet" => return Ok(Network::Wired),
        "802-11-wireless" => {}
        "" => return Ok(Network::Disconnected),
        _ => return Ok(Network::Other),
    }
    let active: OwnedObjectPath =
        property(connection, PROGRAM, PATH, PROGRAM, "PrimaryConnection").await?;
    let interface = "org.freedesktop.NetworkManager.Connection.Active";
    let point: OwnedObjectPath =
        property(connection, PROGRAM, active.as_str(), interface, "SpecificObject").await?;
    let interface = "org.freedesktop.NetworkManager.AccessPoint";
    // The access point can change between two calls.
    let strength = property(connection, PROGRAM, point.as_str(), interface, "Strength").await;
    Ok(Network::Wireless(strength.unwrap_or(0)))
}
