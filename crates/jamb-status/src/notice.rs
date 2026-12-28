//! The notifications of Jamb itself.

use std::collections::HashMap;

use zbus::connection::Builder;
use zbus::{Connection, Variant, block_on};

pub const NAME: &str = "org.freedesktop.Notifications";
pub const PATH: &str = "/org/freedesktop/Notifications";

/// The action of a click on the notification.
const CLICK: &str = "default";

/// Shows a notification and returns its number. The user can click it if the action has a name.
pub async fn show(bus: &Connection, title: &str, text: &str, action: &str) -> zbus::Result<u32> {
    let actions = if action.is_empty() { Vec::new() } else { vec![CLICK, action] };
    let hints = HashMap::<&str, Variant<'_>>::new();
    let body = ("Jamb", 0_u32, "", title, plain(text), actions, hints, -1_i32);
    let reply = bus.call_method(Some(NAME), PATH, Some(NAME), "Notify", &body).await?;
    reply.body().deserialize()
}

/// Shows a notification from a program without a connection to the session bus.
pub fn send(title: &str, text: &str) -> zbus::Result<()> {
    block_on(async {
        let bus = crate::connect(Builder::session()).await?;
        show(&bus, title, text, "").await?;
        Ok(())
    })
}

/// Writes the signs of the markup so that they stay text.
fn plain(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}
