//! A notification of this program.

use std::collections::HashMap;

use futures::stream::StreamExt;
use zbus::message::Type;
use zbus::names::MemberName;
use zbus::{Connection, MatchRule, MessageStream, Variant};

use crate::bus::call;

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const SERVICE: (&str, &str, &str) = (NAME, PATH, NAME);

/// The action of a click on the notification.
const CLICK: &str = "default";

#[derive(Debug)]
pub struct Notice {
    bus: Connection,
    number: u32,
    events: MessageStream,
}

impl Notice {
    /// Shows a notification. The user can click it if the action has a name.
    pub async fn show(
        bus: &Connection,
        heading: &str,
        text: &str,
        action: &str,
    ) -> zbus::Result<Self> {
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(NAME)
            .path(PATH)
            .interface(NAME)
            .build()?;
        let events = MessageStream::for_match_rule(rule, bus, None).await?;
        let actions = if action.is_empty() { Vec::new() } else { vec![CLICK, action] };
        let hints = HashMap::<&str, Variant<'_>>::new();
        let body = ("Jamb", 0_u32, "", heading, plain(text), actions, hints, -1_i32);
        let number = call(bus, SERVICE, "Notify", &body).await?;
        Ok(Self { bus: bus.clone(), number, events })
    }

    /// Waits until the notification ends, and returns true after a click.
    pub async fn is_clicked(&mut self) -> bool {
        while let Some(Ok(event)) = self.events.next().await {
            let (header, body) = (event.header(), event.body());
            match header.member().map(MemberName::as_str) {
                Some("ActionInvoked") => {
                    if matches!(body.deserialize::<(u32, String)>(), Ok((number, _)) if number == self.number)
                    {
                        return true;
                    }
                }
                Some("NotificationClosed") => {
                    if matches!(body.deserialize::<(u32, u32)>(), Ok((number, _)) if number == self.number)
                    {
                        return false;
                    }
                }
                _ => {}
            }
        }
        false
    }

    pub async fn close(&self) {
        // The user can have closed it already.
        let _: zbus::Result<()> =
            call(&self.bus, SERVICE, "CloseNotification", &(self.number,)).await;
    }
}

/// Writes the signs of the markup so that they stay text.
fn plain(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}
