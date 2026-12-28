//! The service `org.gnome.keyring.SystemPrompter`, from which the keyring, the SSH keys and `GnuPG` request a password.
//!
//! GCR defines it. Each call returns at once, and the answers go to an object of the client.

use std::collections::HashMap;

use futures::stream::{Stream, StreamExt};
use zbus::message::{Flags, Type};
use zbus::names::MemberName;
use zbus::{Connection, Message, MessageStream, OwnedObjectPath, OwnedVariant, Variant, fdo};

use crate::exchange::{Key, Zeros};
use crate::program::Program;
use crate::queue::{Client, Reply};
use crate::wire::{Keyring, Kind, limited};

pub const NAME: &str = "org.gnome.keyring.SystemPrompter";
pub const PATH: &str = "/org/gnome/keyring/Prompter";
const INTERFACE: &str = "org.gnome.keyring.internal.Prompter";
const CALLBACK: &str = "org.gnome.keyring.internal.Prompter.Callback";

pub type Properties = HashMap<String, OwnedVariant>;

/// A call of a client with the header of its message.
#[derive(Debug)]
pub struct Call {
    pub message: Message,
    pub client: Client,
    pub method: Method,
}

#[derive(Debug)]
pub enum Method {
    Begin,
    Perform {
        kind: String,
        /// The properties that have changed since the last question.
        changes: Properties,
        exchange: String,
    },
    Stop,
}

/// Returns the calls of all clients.
///
/// A client of GCR ignores an answer that comes before the end of its call. The macro for services cannot promise this
/// order, so the program reads the messages itself.
pub fn calls(bus: &Connection) -> impl Stream<Item = Call> + use<> {
    let bus = bus.clone();
    MessageStream::from(&bus).filter_map(move |message| {
        let bus = bus.clone();
        async move {
            let message = message.ok()?;
            if message.header().message_type() != Type::MethodCall {
                return None;
            }
            match read(&message) {
                Ok((client, method)) => Some(Call { message, client, method }),
                Err(error) => {
                    let _ = bus.reply_dbus_error(&message.header(), error).await;
                    None
                }
            }
        }
    })
}

fn read(message: &Message) -> fdo::Result<(Client, Method)> {
    let (header, body) = (message.header(), message.body());
    let is_here = header.interface().is_some_and(|name| name.as_str() == INTERFACE)
        && header.path().is_some_and(|path| path.as_str() == PATH);
    if !is_here {
        return Err(fdo::Error::UnknownMethod("The object does not have this method".into()));
    }
    let (path, method): (OwnedObjectPath, _) = match header.member().map(MemberName::as_str) {
        Some("BeginPrompting") => (body.deserialize()?, Method::Begin),
        Some("StopPrompting") => (body.deserialize()?, Method::Stop),
        Some("PerformPrompt") => {
            let (path, kind, changes, exchange) = body.deserialize()?;
            (path, Method::Perform { kind, changes, exchange })
        }
        _ => return Err(fdo::Error::UnknownMethod("The object does not have this method".into())),
    };
    let name = header.sender().map_or_default(ToString::to_string);
    Ok((Client { name, path: path.to_string() }, method))
}

/// Ends the call of a client.
pub async fn finish(bus: &Connection, call: &Message, result: Result<(), &'static str>) {
    let header = call.header();
    let sent = match result {
        Ok(()) => bus.reply(&header, &()).await,
        Err(reason) => bus.reply_dbus_error(&header, fdo::Error::Failed(reason.into())).await,
    };
    if let Err(error) = sent {
        eprintln!("Could not answer a client: {error}");
    }
}

/// The parts of a client that stay the same for all its questions.
#[derive(Debug)]
pub struct Session {
    pub key: Key,
    pub program: Option<Program>,
    properties: Properties,
}

impl Session {
    pub fn new(key: Key, program: Option<Program>) -> Self {
        Self { key, program, properties: Properties::new() }
    }

    /// Returns the question from all properties of the client until now.
    pub fn question(&mut self, kind: &str, changes: Properties, exchange: String) -> Keyring {
        self.properties.extend(changes);
        let text = |name| self.text(name).unwrap_or_default();
        let label =
            |name, usual: &str| self.text(name).map_or_else(|| usual.into(), |it| plain(&it));
        let choice = Some(plain(&text("choice-label"))).filter(|label| !label.is_empty());
        let kind = match kind {
            "confirm" => Kind::Confirm,
            _ if self.is_set("password-new") => Kind::New,
            _ => Kind::Password,
        };
        let is_oo7 = self.program.as_ref().is_some_and(|program| program.process == "oo7-daemon");
        Keyring {
            heading: text("message"),
            text: text("description"),
            warning: text("warning"),
            kind,
            choice: choice.map(|label| (label, self.is_set("choice-chosen"))),
            accept: Some(label("continue-label", "Continue"))
                .filter(|label| !label.is_empty())
                .unwrap_or_else(|| "Continue".into()),
            cancel: label("cancel-label", "Cancel"),
            program: self.program.clone(),
            key: self.key.clone(),
            exchange,
            zeros: if is_oo7 { Zeros::Kept } else { Zeros::Dropped },
        }
    }

    fn value(&self, name: &str) -> Option<&Variant<'static>> {
        let mut value: &Variant<'static> = self.properties.get(name)?;
        // GCR puts each value into a second variant.
        while let Variant::Variant(inner) = value {
            value = inner;
        }
        Some(value)
    }

    fn text(&self, name: &str) -> Option<String> {
        match self.value(name)? {
            Variant::Str(text) => Some(limited(text.trim())),
            _ => None,
        }
    }

    fn is_set(&self, name: &str) -> bool {
        matches!(self.value(name), Some(Variant::Bool(true)))
    }
}

/// Removes the mark before the letter that opens a button in GTK.
fn plain(label: &str) -> String {
    let mut letters = label.chars();
    let mut plain = String::with_capacity(label.len());
    while let Some(letter) = letters.next() {
        if letter == '_' {
            plain.extend(letters.next());
        } else {
            plain.push(letter);
        }
    }
    plain
}

/// Sends an answer to a client. Nothing waits for the result, because a client can hang.
pub async fn reply(
    bus: &Connection,
    client: &Client,
    session: &Session,
    reply: Reply,
) -> anyhow::Result<()> {
    let mut properties = HashMap::new();
    let (word, exchange) = match reply {
        Reply::Ready => ("", session.key.open()?),
        Reply::No => ("no", session.key.open()?),
        Reply::Yes { exchange, chosen, strength } => {
            // A client of GCR reads only a value in a second variant.
            let wrap = |value| Variant::Variant(Box::new(value));
            properties.insert("choice-chosen", wrap(Variant::from(chosen)));
            // The keyring of GNOME takes a new password without this number for an empty one.
            properties.insert("password-strength", wrap(Variant::from(strength)));
            ("yes", exchange)
        }
    };
    Ok(call(bus, client, "PromptReady", &(word, properties, exchange)).await?)
}

pub async fn end(bus: &Connection, client: &Client) -> anyhow::Result<()> {
    Ok(call(bus, client, "PromptDone", &()).await?)
}

async fn call<B>(bus: &Connection, client: &Client, method: &str, body: &B) -> zbus::Result<()>
where
    B: serde::Serialize + zbus::Type,
{
    let message = Message::method_call(client.path.as_str(), method);
    let mut message = message.interface(CALLBACK).with_flags(Flags::NO_REPLY_EXPECTED);
    // A client without a name is directly connected, as in the tests.
    if !client.name.is_empty() {
        message = message.destination(client.name.as_str());
    }
    bus.send(&message.build(body)?).await
}
