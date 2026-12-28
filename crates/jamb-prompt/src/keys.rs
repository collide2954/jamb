//! The keyring, in which the passwords of networks and drives are. Its interface is the Secret Service, which the keyring
//! of GNOME and oo7 have. The attributes of a password are those of GNOME, so a password that GNOME has saved works here.

use std::collections::HashMap;

use futures::stream::StreamExt;
use serde::de::DeserializeOwned;
use zbus::message::Type;
use zbus::{Connection, MatchRule, MessageStream, OwnedObjectPath, OwnedVariant, Variant};

use crate::bus::{PROPERTIES, call};
use crate::wire::Secret;

const NAME: &str = "org.freedesktop.secrets";
const PATH: &str = "/org/freedesktop/secrets";
const SERVICE: &str = "org.freedesktop.Secret.Service";
const COLLECTION: &str = "org.freedesktop.Secret.Collection";
const ITEM: &str = "org.freedesktop.Secret.Item";
const SESSION: &str = "org.freedesktop.Secret.Session";
const PROMPT: &str = "org.freedesktop.Secret.Prompt";

/// The path that means that there is no object.
const NONE: &str = "/";

/// The names and the values by which a program finds its passwords.
pub type Attributes = HashMap<String, String>;

/// A password with its session, the numbers of its encryption, and its type.
type Value = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

#[derive(Clone, Debug)]
pub struct Keys {
    pub bus: Connection,
}

impl Keys {
    async fn call<B, T>(
        &self,
        path: &str,
        interface: &str,
        method: &str,
        body: &B,
    ) -> zbus::Result<T>
    where
        B: serde::Serialize + zbus::DynamicType,
        T: DeserializeOwned + zbus::Type,
    {
        call(&self.bus, (NAME, path, interface), method, body).await
    }

    /// Returns the passwords with these attributes. A locked keyring first asks the user for its own password.
    pub async fn find(&self, wanted: &[(&str, &str)]) -> zbus::Result<Vec<(Attributes, Secret)>> {
        let items = self.search(wanted).await?;
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let session = self.start().await?;
        let values: zbus::Result<HashMap<OwnedObjectPath, Value>> =
            self.call(PATH, SERVICE, "GetSecrets", &(&items, &session)).await;
        self.end(&session).await;
        let mut found = Vec::new();
        for (item, (_, _, value, _)) in values? {
            let attributes: OwnedVariant =
                self.call(&item, PROPERTIES, "Get", &(ITEM, "Attributes")).await?;
            if let (Ok(attributes), Ok(value)) =
                (Attributes::try_from(attributes), String::from_utf8(value))
            {
                found.push((attributes, Secret(value)));
            }
        }
        Ok(found)
    }

    /// Saves a password in the usual keyring. It takes the place of one with the same attributes.
    pub async fn save(
        &self,
        label: &str,
        attributes: &[(&str, &str)],
        secret: &Secret,
    ) -> zbus::Result<()> {
        let keyring = self.keyring().await?;
        if keyring.as_str() == NONE || self.unlock(vec![keyring.clone()]).await?.is_empty() {
            // The user has refused.
            return Ok(());
        }
        let session = self.start().await?;
        let attributes: HashMap<&str, &str> = attributes.iter().copied().collect();
        let properties = HashMap::from([
            ("org.freedesktop.Secret.Item.Label", Variant::from(label)),
            ("org.freedesktop.Secret.Item.Attributes", Variant::from(attributes)),
        ]);
        let value = (&session, Vec::<u8>::new(), secret.0.as_bytes(), "text/plain");
        let body = (properties, value, true);
        let created: zbus::Result<(OwnedObjectPath, OwnedObjectPath)> =
            self.call(&keyring, COLLECTION, "CreateItem", &body).await;
        self.end(&session).await;
        self.complete(&created?.1).await?;
        Ok(())
    }

    /// Removes all passwords with these attributes.
    pub async fn remove(&self, attributes: &[(&str, &str)]) -> zbus::Result<()> {
        for item in self.search(attributes).await? {
            let prompt: OwnedObjectPath = self.call(&item, ITEM, "Delete", &()).await?;
            self.complete(&prompt).await?;
        }
        Ok(())
    }

    /// Returns the unlocked items with these attributes.
    async fn search(&self, attributes: &[(&str, &str)]) -> zbus::Result<Vec<OwnedObjectPath>> {
        let attributes: HashMap<&str, &str> = attributes.iter().copied().collect();
        let (mut items, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) =
            self.call(PATH, SERVICE, "SearchItems", &(attributes,)).await?;
        items.extend(self.unlock(locked).await?);
        Ok(items)
    }

    /// Unlocks items or keyrings, and returns those that are open then.
    async fn unlock(&self, locked: Vec<OwnedObjectPath>) -> zbus::Result<Vec<OwnedObjectPath>> {
        if locked.is_empty() {
            return Ok(locked);
        }
        let (open, prompt): (Vec<OwnedObjectPath>, OwnedObjectPath) =
            self.call(PATH, SERVICE, "Unlock", &(&locked,)).await?;
        let is_asked = prompt.as_str() != NONE;
        Ok(if is_asked && self.complete(&prompt).await? { locked } else { open })
    }

    /// Returns the keyring for new passwords, and creates it if there is none.
    async fn keyring(&self) -> zbus::Result<OwnedObjectPath> {
        let usual = ("default",);
        let keyring: OwnedObjectPath = self.call(PATH, SERVICE, "ReadAlias", &usual).await?;
        if keyring.as_str() != NONE {
            return Ok(keyring);
        }
        let label = Variant::from("Default keyring");
        let properties = HashMap::from([("org.freedesktop.Secret.Collection.Label", label)]);
        let body = (properties, "default");
        let (_, prompt): (OwnedObjectPath, OwnedObjectPath) =
            self.call(PATH, SERVICE, "CreateCollection", &body).await?;
        self.complete(&prompt).await?;
        self.call(PATH, SERVICE, "ReadAlias", &usual).await
    }

    /// Starts a session without encryption. Every program that can read this bus can also ask the keyring itself.
    async fn start(&self) -> zbus::Result<OwnedObjectPath> {
        let body = ("plain", Variant::from(""));
        let (_, session): (OwnedVariant, OwnedObjectPath) =
            self.call(PATH, SERVICE, "OpenSession", &body).await?;
        Ok(session)
    }

    async fn end(&self, session: &OwnedObjectPath) {
        // The keyring also ends it with this program.
        let _: zbus::Result<()> = self.call(session, SESSION, "Close", &()).await;
    }

    /// Lets the keyring ask the user, and returns true if the user agrees.
    async fn complete(&self, prompt: &OwnedObjectPath) -> zbus::Result<bool> {
        if prompt.as_str() == NONE {
            return Ok(true);
        }
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .path(prompt.as_str())
            .interface(PROMPT)
            .member("Completed")
            .build()?;
        let mut ends = MessageStream::for_match_rule(rule, &self.bus, None).await?;
        let _: () = self.call(prompt, PROMPT, "Prompt", &("",)).await?;
        let Some(end) = ends.next().await else {
            return Ok(false);
        };
        let (is_refused, _): (bool, OwnedVariant) = end?.body().deserialize()?;
        Ok(!is_refused)
    }
}
