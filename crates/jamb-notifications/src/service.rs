//! The service `org.freedesktop.Notifications`, version 1.3 of the specification.

#![expect(
    clippy::needless_pass_by_value,
    clippy::too_many_arguments,
    clippy::unused_self,
    clippy::used_underscore_binding,
    reason = "The specification and the macro decide the form of the methods"
)]

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use iced::futures::channel::mpsc::UnboundedSender;
use zbus::connection::Builder;
use zbus::{Connection, Variant, interface};

use crate::store::{Request, Signal};

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";

/// A call of an app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Call {
    Add { id: u32, request: Request },
    Close { id: u32 },
}

#[derive(Debug)]
struct Service {
    calls: UnboundedSender<Call>,
    first: u32,
    next: u32,
}

impl Service {
    /// The numbers start with the present time, so that they differ from those before a restart of this program.
    fn new(calls: UnboundedSender<Call>) -> Self {
        let seconds = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        // The protocol does not permit 0.
        let first = u32::try_from(seconds).unwrap_or_default().max(1);
        Self { calls, first, next: first }
    }

    fn call(&self, call: Call) {
        // The program ends when nobody receives the calls.
        let _ = self.calls.unbounded_send(call);
    }
}

#[interface(name = "org.freedesktop.Notifications")]
impl Service {
    fn notify(
        &mut self,
        app_name: String,
        replaces_id: u32,
        _app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, Variant<'_>>,
        _expire_timeout: i32,
    ) -> u32 {
        let id = if (self.first..self.next).contains(&replaces_id) {
            replaces_id
        } else {
            let id = self.next;
            self.next = self.next.saturating_add(1);
            id
        };
        let (pairs, _) = actions.as_chunks::<2>();
        let pairs = pairs.iter().map(|[key, name]| (key.clone(), name.clone()));
        let request = Request {
            app: app_name,
            app_id: hints.get("desktop-entry").and_then(string).unwrap_or_default(),
            title: summary,
            body,
            actions: pairs.collect(),
            critical: matches!(hints.get("urgency"), Some(Variant::U8(2))),
            transient: is_set(hints.get("transient")),
            resident: is_set(hints.get("resident")),
        };
        self.call(Call::Add { id, request });
        id
    }

    fn close_notification(&self, id: u32) {
        self.call(Call::Close { id });
    }

    fn get_capabilities(&self) -> Vec<&'static str> {
        vec!["actions", "body", "persistence"]
    }

    fn get_server_information(&self) -> (&'static str, &'static str, &'static str, &'static str) {
        ("Jamb", "Jamb", env!("CARGO_PKG_VERSION"), "1.3")
    }
}

fn string(value: &Variant<'_>) -> Option<String> {
    if let Variant::Str(text) = value { Some(text.as_str().to_owned()) } else { None }
}

/// Some apps send a number for a boolean hint.
fn is_set(value: Option<&Variant<'_>>) -> bool {
    match value {
        Some(Variant::Bool(set)) => *set,
        Some(Variant::U8(number)) => *number != 0,
        Some(Variant::I32(number)) => *number != 0,
        Some(Variant::U32(number)) => *number != 0,
        _ => false,
    }
}

/// Offers the service on the session bus.
pub async fn serve(calls: UnboundedSender<Call>) -> zbus::Result<Connection> {
    Builder::session().name(NAME).serve_at(PATH, Service::new(calls)).build().await
}

pub async fn send(connection: Connection, signals: Vec<Signal>) -> zbus::Result<()> {
    for signal in signals {
        match signal {
            Signal::Closed { id, reason } => {
                let body = (id, reason as u32);
                connection
                    .emit_signal(None::<&str>, PATH, NAME, "NotificationClosed", &body)
                    .await?;
            }
            Signal::Action { id, key } => {
                connection
                    .emit_signal(None::<&str>, PATH, NAME, "ActionInvoked", &(id, key))
                    .await?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;

    use iced::futures::channel::mpsc::{UnboundedReceiver, unbounded};
    use iced::futures::{StreamExt, future};
    use zbus::{Guid, MessageStream, block_on};

    use super::*;
    use crate::store::Reason;

    /// Connects an app directly to the service, without a bus.
    async fn connect() -> (Connection, Connection, UnboundedReceiver<Call>) {
        let (one, other) = UnixStream::pair().unwrap();
        let (sender, calls) = unbounded();
        let service = Builder::unix_stream(one)
            .server(Guid::generate())
            .p2p()
            .serve_at(PATH, Service::new(sender))
            .build();
        let app = Builder::unix_stream(other).p2p().build();
        let (service, app) = future::try_join(service, app).await.unwrap();
        (service, app, calls)
    }

    async fn notify(app: &Connection, replaces: u32, hints: &[(&str, Variant<'_>)]) -> u32 {
        let hints: HashMap<&str, &Variant<'_>> =
            hints.iter().map(|(name, value)| (*name, value)).collect();
        let actions = ["default", "Open", "reply", "Reply", "odd"];
        let body = ("Signal", replaces, "", "Ada", "Hello", &actions[..], hints, -1);
        let reply = app.call_method(None::<&str>, PATH, Some(NAME), "Notify", &body).await;
        reply.unwrap().body().deserialize().unwrap()
    }

    #[test]
    fn an_app_can_add_replace_and_close_a_notification() {
        block_on(async {
            let (_service, app, mut calls) = connect().await;
            let hints = [
                ("desktop-entry", Variant::from("org.signal.Signal")),
                ("urgency", Variant::from(2_u8)),
                ("transient", Variant::from(1_i32)),
                ("resident", Variant::from(false)),
            ];
            let id = notify(&app, 0, &hints).await;
            let pair = |key: &str, name: &str| (key.to_owned(), name.to_owned());
            let request = Request {
                app: "Signal".into(),
                app_id: "org.signal.Signal".into(),
                title: "Ada".into(),
                body: "Hello".into(),
                actions: vec![pair("default", "Open"), pair("reply", "Reply")],
                critical: true,
                transient: true,
                resident: false,
            };
            assert_eq!(calls.next().await, Some(Call::Add { id, request }));

            assert_eq!(notify(&app, id, &[]).await, id);
            // Nobody has this number, so the service selects one.
            assert_eq!(notify(&app, id + 7, &[]).await, id + 1);
            calls.next().await;
            calls.next().await;
            let close = app.call_method(None::<&str>, PATH, Some(NAME), "CloseNotification", &id);
            close.await.unwrap();
            assert_eq!(calls.next().await, Some(Call::Close { id }));
        });
    }

    #[test]
    fn an_app_receives_its_action_and_the_end() {
        block_on(async {
            let (service, app, _calls) = connect().await;
            let mut messages = MessageStream::from(&app);
            let action = Signal::Action { id: 7, key: "reply".into() };
            let closed = Signal::Closed { id: 7, reason: Reason::Dismissed };
            send(service, vec![action, closed]).await.unwrap();
            let first = messages.next().await.unwrap().unwrap();
            assert_eq!(first.header().member().unwrap().as_str(), "ActionInvoked");
            assert_eq!(first.body().deserialize::<(u32, String)>().unwrap(), (7, "reply".into()));
            let second = messages.next().await.unwrap().unwrap();
            assert_eq!(second.header().member().unwrap().as_str(), "NotificationClosed");
            assert_eq!(second.body().deserialize::<(u32, u32)>().unwrap(), (7, 2));
        });
    }

    #[test]
    fn the_service_names_itself_and_its_functions() {
        block_on(async {
            let (_service, app, _calls) = connect().await;
            let ask = |method: &'static str| {
                let app = app.clone();
                async move {
                    app.call_method(None::<&str>, PATH, Some(NAME), method, &()).await.unwrap()
                }
            };
            let functions: Vec<String> = ask("GetCapabilities").await.body().deserialize().unwrap();
            assert_eq!(functions, ["actions", "body", "persistence"]);
            let (name, _, _, version): (String, String, String, String) =
                ask("GetServerInformation").await.body().deserialize().unwrap();
            assert_eq!((name.as_str(), version.as_str()), ("Jamb", "1.3"));
        });
    }
}
