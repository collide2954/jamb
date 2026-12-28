//! A notification of this program.

use futures::stream::StreamExt;
use jamb_status::notice::{self, NAME, PATH};
use zbus::message::Type;
use zbus::names::MemberName;
use zbus::{Connection, MatchRule, MessageStream};

use crate::bus::call;

const SERVICE: (&str, &str, &str) = (NAME, PATH, NAME);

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
        let number = notice::show(bus, heading, text, action).await?;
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
