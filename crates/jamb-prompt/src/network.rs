//! The agent of `NetworkManager`, from which it requests the passwords that it does not have itself.
//!
//! The keyring has the passwords that only this user can use. The dialog opens only for a tunnel, because the panel for the
//! network has a field for the password of a Wi-Fi network.

#![expect(clippy::used_underscore_binding, reason = "The macro of `zbus` uses all arguments")]

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures::channel::oneshot;
use futures::stream::StreamExt;
use jamb_status::join::follow_tunnel;
use jamb_status::reason;
use zbus::message::Header;
use zbus::{Connection, DBusError, OwnedObjectPath, OwnedVariant, Variant, interface};

use crate::bus::{call, call_bus, follow, is_from};
use crate::helper::{Form, Helper, Tunnel};
use crate::keys::Keys;
use crate::notice::Notice;
use crate::talk::{Silence, Talks};
use crate::wait::{background, unless, wait};
use crate::wire::{Answer, Field, Fields, Question, Secret, limited};

const NAME: &str = "org.freedesktop.NetworkManager";
pub const PATH: &str = "/org/freedesktop/NetworkManager/SecretAgent";
const MANAGER: &str = "/org/freedesktop/NetworkManager/AgentManager";

/// The name of this agent, and the number for an agent that understands the hints of a tunnel.
const REGISTRATION: (&str, u32) = ("jamb-prompt", 1);

/// The numbers of `NMSecretAgentGetSecretsFlags`.
const MAY_ASK: u32 = 1;
const IS_NEW: u32 = 1 << 1;
const BY_USER: u32 = 1 << 2;

/// The number of `NMSettingSecretFlags` for a password that the agent saves.
const OWN: u32 = 1;

/// `NetworkManager` waits for two minutes. A dialog that is open for longer would do nothing.
const PATIENCE: Duration = Duration::from_secs(118);

const TUNNEL: &str = "vpn";

type Properties = HashMap<String, OwnedVariant>;
type Settings = HashMap<String, Properties>;

#[derive(Debug, DBusError)]
#[zbus(prefix = "org.freedesktop.NetworkManager.SecretAgent")]
pub enum Error {
    #[zbus(error)]
    Bus(zbus::Error),
    Failed(String),
    PermissionDenied(String),
    UserCanceled(String),
    AgentCanceled(String),
    NoSecrets(String),
}

/// The requests that wait for their passwords, by the connection and the group of its settings.
type Requests = Arc<Mutex<HashMap<(String, String), oneshot::Sender<()>>>>;

/// The tunnels that connect with the texts of a dialog, by their number. Each has the names of the fields.
type Tries = Arc<Mutex<HashMap<String, (Vec<String>, oneshot::Sender<()>)>>>;

#[derive(Clone, Debug)]
pub struct Agent {
    talks: Talks,
    keys: Keys,
    requests: Requests,
    tries: Tries,
}

/// A request of `NetworkManager` for the passwords in one group of the settings.
struct Request<'a> {
    bus: &'a Connection,
    path: &'a str,
    id: String,
    name: String,
    group: String,
    hints: Vec<String>,
    flags: u32,
}

impl Request<'_> {
    const fn has(&self, flag: u32) -> bool {
        self.flags & flag != 0
    }
}

/// Registers the agent, and again after each start of `NetworkManager`.
pub async fn serve(bus: Connection, agent: Agent) -> zbus::Result<()> {
    let mut owners = follow(&bus, NAME).await?;
    let mut owner = call_bus(&bus, "GetNameOwner", NAME).await.unwrap_or_default();
    loop {
        if !String::is_empty(&owner) {
            let manager = (NAME, MANAGER, "org.freedesktop.NetworkManager.AgentManager");
            let method = "RegisterWithCapabilities";
            if let Err(error) = call::<_, ()>(&bus, manager, method, &REGISTRATION).await {
                eprintln!("Could not register for the passwords of networks: {error}");
            }
        }
        let Some(next) = owners.next().await else {
            return Ok(());
        };
        // The service that has asked has ended.
        agent.change(HashMap::clear);
        agent.tries.lock().unwrap_or_else(PoisonError::into_inner).clear();
        owner = next;
    }
}

impl Agent {
    pub fn new(talks: Talks, keys: Keys) -> Self {
        Self { talks, keys, requests: Requests::default(), tries: Tries::default() }
    }

    fn change<T>(
        &self,
        change: impl FnOnce(&mut HashMap<(String, String), oneshot::Sender<()>>) -> T,
    ) -> T {
        change(&mut self.requests.lock().unwrap_or_else(PoisonError::into_inner))
    }

    async fn find(
        &self,
        request: &Request<'_>,
        connection: &Settings,
    ) -> Result<Properties, Error> {
        if request.group == TUNNEL {
            let details = connection.get(TUNNEL).cloned().unwrap_or_default();
            return self.find_tunnel(request, &details).await;
        }
        let missing = || Error::NoSecrets("The keyring has no password of this network".into());
        if request.has(IS_NEW) {
            return Err(missing());
        }
        let saved = self.saved(&request.id, &request.group).await?;
        if saved.is_empty() {
            return Err(missing());
        }
        let owned =
            |(name, secret): (String, Secret)| Ok((name, Variant::from(secret.0).try_into()?));
        saved.into_iter().map(owned).collect()
    }

    /// Returns the names and the passwords of a connection in the keyring.
    async fn saved(&self, id: &str, group: &str) -> zbus::Result<HashMap<String, Secret>> {
        let found = self.keys.find(&[("connection-uuid", id), ("setting-name", group)]).await?;
        let named = |(mut attributes, secret): (HashMap<String, String>, Secret)| {
            Some((attributes.remove("setting-key")?, secret))
        };
        Ok(found.into_iter().filter_map(named).collect())
    }

    async fn find_tunnel(
        &self,
        request: &Request<'_>,
        details: &Properties,
    ) -> Result<Properties, Error> {
        let service = details.get("service-type").and_then(text_of).unwrap_or_default();
        let helper = Helper::find(&service)
            .ok_or_else(|| Error::Failed(format!("`{service}` has no program for passwords")))?;
        let texts = |name: &str| details.get(name).and_then(texts_of).unwrap_or_default();
        let mut secrets: HashMap<String, Secret> =
            texts("secrets").into_iter().map(|(name, value)| (name, Secret(value))).collect();
        match self.saved(&request.id, TUNNEL).await {
            Ok(saved) => secrets.extend(saved),
            Err(error) => eprintln!("Could not read the keyring: {}", reason(&error)),
        }
        let may_ask = request.has(MAY_ASK);
        if helper.has_window() && may_ask && !request.has(BY_USER) {
            self.announce(&request.name).await?;
        }
        let tunnel = Tunnel {
            id: request.id.clone(),
            name: request.name.clone(),
            service,
            data: texts("data"),
            secrets,
            hints: request.hints.clone(),
            may_ask,
            is_new: request.has(IS_NEW),
        };
        let form = helper.run(&tunnel).await;
        let form = form.map_err(|error| Error::Failed(format!("{error:#}")))?;
        let Form { known, .. } = form.as_ref().ok_or_else(refused)?;
        let (mut all, mut new) = (known.clone(), Vec::new());
        if helper.has_window() {
            new.clone_from(known);
        } else if let Some(form) = form.filter(|form| !form.missing.is_empty()) {
            if !may_ask {
                return Err(Error::NoSecrets("The user has to type a password".into()));
            }
            if !request.has(BY_USER) {
                self.announce(&request.name).await?;
            }
            new = self.ask(request, form).await?;
            all.extend(new.iter().cloned());
        }
        let names: Vec<String> = new.iter().map(|(name, _)| name.clone()).collect();
        new.retain(|(name, secret)| {
            let flags = tunnel.data.get(&format!("{name}-flags"));
            flags.is_some_and(|flags| is_own(flags)) && !secret.0.is_empty()
        });
        if may_ask && !names.is_empty() {
            let end = format!("secret for {}/{}/vpn", request.name, tunnel.service);
            self.follow(request, names, &end, new);
        }
        let all = all.into_iter().map(|(name, secret)| (name, secret.0));
        let all: HashMap<String, String> = all.collect();
        Ok(Properties::from([("secrets".into(), Variant::from(all).try_into()?)]))
    }

    /// Opens the dialog, and returns the names of the fields with their texts.
    async fn ask(&self, request: &Request<'_>, form: Form) -> Result<Vec<(String, Secret)>, Error> {
        let (names, mut items): (Vec<String>, Vec<Field>) = form.missing.into_iter().unzip();
        let last = self.tries.lock().unwrap_or_else(PoisonError::into_inner).remove(&request.id);
        // The tunnel is still connecting. `NetworkManager` does not say that the server has refused the login.
        let is_again = last.is_some_and(|(last, end)| last == names && !end.is_canceled());
        if let ([field], true) = (items.as_mut_slice(), is_again || request.has(IS_NEW)) {
            field.value = Secret::default();
        }
        let warning = if is_again { "The server refused the login" } else { "" };
        let question = Question::Fields(Fields {
            heading: limited(&format!("Connect to “{}”", request.name)),
            text: limited(&form.text),
            warning: warning.into(),
            items,
            accept: "Connect".into(),
            ..Fields::default()
        });
        match self.talks.start().ask(question).await {
            Ok(Answer::Fields { texts, .. }) => Ok(names.into_iter().zip(texts).collect()),
            Err(Silence::Replaced) => Err(replaced()),
            Ok(_) | Err(Silence::Refused) => Err(refused()),
        }
    }

    /// Asks with a notification first, because the user has not started the connection. The dialog would interrupt the work.
    async fn announce(&self, name: &str) -> Result<(), Error> {
        let text = "This VPN needs a password.";
        let notice = Notice::show(&self.keys.bus, name, text, "Connect").await;
        let mut notice = notice.map_err(|_| refused())?;
        if notice.is_clicked().await { Ok(()) } else { Err(refused()) }
    }

    /// Follows a tunnel until it has connected. Then it saves the new passwords, because they can be wrong before. The dialog
    /// has closed the panel for the network, so a notification reports a failure.
    fn follow(
        &self,
        request: &Request<'_>,
        names: Vec<String>,
        end: &str,
        secrets: Vec<(String, Secret)>,
    ) {
        let (next, newer) = oneshot::channel();
        let id = request.id.clone();
        let mut tries = self.tries.lock().unwrap_or_else(PoisonError::into_inner);
        tries.insert(id.clone(), (names, next));
        drop(tries);
        let (keys, bus) = (self.keys.clone(), request.bus.clone());
        let (path, name) = (request.path.to_owned(), request.name.clone());
        let end = end.to_owned();
        background(async move {
            match unless(newer, follow_tunnel(&bus, &path)).await {
                Some(Ok(true)) => {}
                None | Some(Ok(false)) => return,
                Some(Err(failure)) => {
                    let text = format!("{}.", failure.text);
                    if let Err(error) = Notice::show(&keys.bus, &name, &text, "").await {
                        eprintln!("Could not show a notification: {error}");
                    }
                    return;
                }
            }
            for (key, secret) in secrets {
                let label = format!("VPN {key} {end}");
                let attributes = attributes(&id, TUNNEL, &key);
                if let Err(error) = keys.save(&label, &attributes, &secret).await {
                    eprintln!("Could not save the password of a network: {}", reason(&error));
                }
            }
        });
    }

    /// Refuses all callers except `NetworkManager` itself.
    async fn check(&self, bus: &Connection, header: &Header<'_>) -> Result<(), Error> {
        if is_from(bus, header, NAME).await? {
            return Ok(());
        }
        Err(Error::PermissionDenied("Only NetworkManager can request a password here".into()))
    }
}

fn refused() -> Error {
    Error::UserCanceled("The user has refused".into())
}

fn replaced() -> Error {
    Error::AgentCanceled("The request has ended".into())
}

/// Returns the attributes that GNOME uses for the password of a network.
const fn attributes<'a>(id: &'a str, group: &'a str, key: &'a str) -> [(&'a str, &'a str); 4] {
    [
        ("xdg:schema", "org.freedesktop.NetworkManager.Connection"),
        ("connection-uuid", id),
        ("setting-name", group),
        ("setting-key", key),
    ]
}

/// Returns the number and the name of a connection.
fn names(connection: &Settings) -> (String, String) {
    let general = connection.get("connection");
    let text = |name: &str| general.and_then(|it| text_of(it.get(name)?)).unwrap_or_default();
    (text("uuid"), text("id"))
}

fn text_of(value: &OwnedVariant) -> Option<String> {
    String::try_from(value.clone()).ok()
}

fn texts_of(value: &OwnedVariant) -> Option<HashMap<String, String>> {
    HashMap::try_from(value.clone()).ok()
}

fn is_own(flags: &str) -> bool {
    flags.parse::<u32>().is_ok_and(|flags| flags & OWN != 0)
}

/// Returns the passwords of a connection that the agent has to save, each with its group and its key.
fn own_secrets(connection: &Settings) -> Vec<(String, String, Secret)> {
    let mut own = Vec::new();
    for (group, values) in connection {
        for (key, value) in values {
            let flags = values.get(&format!("{key}-flags"));
            if flags.is_some_and(|flags| u32::try_from(flags).is_ok_and(|it| it & OWN != 0))
                && let Some(secret) = text_of(value)
            {
                own.push((group.clone(), key.clone(), Secret(secret)));
            }
        }
        // The flags of a tunnel are beside its other settings, and its passwords are in a group of their own.
        let texts = |name: &str| values.get(name).and_then(texts_of).unwrap_or_default();
        let data = texts("data");
        let secrets = texts("secrets").into_iter();
        own.extend(
            secrets
                .filter(|(key, _)| data.get(&format!("{key}-flags")).is_some_and(|it| is_own(it)))
                .map(|(key, secret)| (group.clone(), key, Secret(secret))),
        );
    }
    own.retain(|(_, _, secret)| !secret.0.is_empty());
    own
}

#[expect(clippy::too_many_arguments, reason = "NetworkManager defines the arguments")]
#[interface(name = "org.freedesktop.NetworkManager.SecretAgent")]
impl Agent {
    async fn get_secrets(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
        connection: Settings,
        connection_path: OwnedObjectPath,
        setting_name: String,
        hints: Vec<String>,
        flags: u32,
    ) -> Result<Settings, Error> {
        self.check(bus, &header).await?;
        let (cancel, canceled) = oneshot::channel();
        let key = (connection_path.to_string(), setting_name.clone());
        // This ends an older request for the same passwords.
        self.change(|requests| requests.insert(key, cancel));
        let (id, name) = names(&connection);
        let (path, group) = (connection_path.as_str(), setting_name.clone());
        let request = Request { bus, path, id, name, group, hints, flags };
        let task = self.find(&request, &connection);
        let end = unless(wait(PATIENCE), canceled);
        let result = unless(end, task).await;
        self.change(|requests| requests.retain(|_, cancel| !cancel.is_canceled()));
        Ok(Settings::from([(setting_name, result.ok_or_else(replaced)??)]))
    }

    async fn cancel_get_secrets(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
        connection_path: OwnedObjectPath,
        setting_name: String,
    ) -> Result<(), Error> {
        self.check(bus, &header).await?;
        self.change(|requests| requests.remove(&(connection_path.to_string(), setting_name)));
        Ok(())
    }

    /// Saves the passwords after a change with another program.
    async fn save_secrets(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
        connection: Settings,
        _connection_path: OwnedObjectPath,
    ) -> Result<(), Error> {
        self.check(bus, &header).await?;
        let (id, name) = names(&connection);
        self.keys.remove(&[("connection-uuid", &id)]).await?;
        for (group, key, secret) in own_secrets(&connection) {
            let label = format!("Network secret for {name}/{group}/{key}");
            self.keys.save(&label, &attributes(&id, &group, &key), &secret).await?;
        }
        Ok(())
    }

    async fn delete_secrets(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
        connection: Settings,
        _connection_path: OwnedObjectPath,
    ) -> Result<(), Error> {
        self.check(bus, &header).await?;
        let (id, _) = names(&connection);
        Ok(self.keys.remove(&[("connection-uuid", &id)]).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owned(value: Variant<'_>) -> OwnedVariant {
        value.try_into().unwrap()
    }

    fn texts(pairs: &[(&str, &str)]) -> OwnedVariant {
        let texts: HashMap<String, String> =
            pairs.iter().map(|(key, value)| ((*key).into(), (*value).into())).collect();
        owned(Variant::from(texts))
    }

    #[test]
    fn the_agent_saves_only_its_own_passwords() {
        let wifi = Properties::from([
            ("psk".into(), owned("one".into())),
            ("psk-flags".into(), owned(OWN.into())),
            ("leap-password".into(), owned("two".into())),
            ("leap-password-flags".into(), owned(0_u32.into())),
            ("key-mgmt".into(), owned("wpa-psk".into())),
        ]);
        let tunnel = Properties::from([
            ("data".into(), texts(&[("password-flags", "1"), ("cert-pass-flags", "2")])),
            ("secrets".into(), texts(&[("password", "three"), ("cert-pass", "four")])),
        ]);
        let settings = Settings::from([("wifi".into(), wifi), (TUNNEL.into(), tunnel)]);
        let mut own = own_secrets(&settings);
        own.sort_by(|one, other| one.0.cmp(&other.0));
        let own: Vec<(&str, &str, &str)> =
            own.iter().map(|(group, key, secret)| (&**group, &**key, &*secret.0)).collect();
        assert_eq!(own, [(TUNNEL, "password", "three"), ("wifi", "psk", "one")]);
    }
}
