//! The agent of `NetworkManager`, from which it requests the passwords that it does not have itself.
//!
//! The keyring has the passwords that only this user can use. The dialog opens for a tunnel and for a network with an account.
//! For the usual password of a Wi-Fi network, the panel for the network has a field.

#![expect(clippy::used_underscore_binding, reason = "The macro of `zbus` uses all arguments")]

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use futures::channel::oneshot;
use futures::stream::StreamExt;
use jamb_status::join::{self, ACCOUNT, IN_AGENT};
use jamb_status::networks::{Properties, Settings, get};
use jamb_status::reason;
use zbus::message::Header;
use zbus::{Connection, DBusError, OwnedObjectPath, OwnedVariant, Variant, interface};

use crate::bus::{call, call_bus, follow, is_from};
use crate::helper::{Form, Helper, Tunnel};
use crate::keys::Keys;
use crate::login::{RECENT, Refusal};
use crate::notice::Notice;
use crate::talk::{Silence, Talks};
use crate::wait::{background, unless, wait};
use crate::wire::{Answer, Field, Fields, Question, Secret, limited};

pub const NAME: &str = "org.freedesktop.NetworkManager";
pub const PATH: &str = "/org/freedesktop/NetworkManager/SecretAgent";
const MANAGER: &str = "/org/freedesktop/NetworkManager/AgentManager";

/// The name of this agent, and the number for an agent that understands the hints of a tunnel.
const REGISTRATION: (&str, u32) = ("jamb-prompt", 1);

/// The numbers of `NMSecretAgentGetSecretsFlags`.
const MAY_ASK: u32 = 1;
const IS_NEW: u32 = 1 << 1;
const BY_USER: u32 = 1 << 2;

/// `NetworkManager` waits for two minutes. A dialog that is open for longer would do nothing.
const PATIENCE: Duration = Duration::from_secs(118);

const TUNNEL: &str = "vpn";

/// The texts of the notification for a connection that starts by itself.
const TUNNEL_NEEDS_PASSWORD: &str = "This VPN needs a password.";
const NEEDS_PASSWORD: &str = "This network needs a password.";

/// The name of the button that starts the connection.
pub const CONNECT: &str = "Connect";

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

/// The connections that are starting with a password of this agent, by their number.
type Tries = Arc<Mutex<HashMap<String, Try>>>;

#[derive(Debug)]
struct Try {
    /// The names of the fields that the user has filled.
    names: Vec<String>,
    start: SystemTime,
    /// The end of this value ends the thread that follows the connection.
    end: oneshot::Sender<()>,
}

/// The passwords for the first login to a network, by the number of its connection. `NetworkManager` receives each one only
/// once, because it requests it again only after a failure.
type Loans = Arc<Mutex<HashMap<String, Option<Secret>>>>;

/// The work after the start of a connection.
#[derive(Debug, Default)]
struct Plan {
    names: Vec<String>,
    /// The passwords for the keyring. Each one has its name and its label.
    secrets: Vec<(String, String, Secret)>,
    /// A notification reports a failure, because the dialog has closed the panel for the network.
    has_report: bool,
}

#[derive(Clone, Debug)]
pub struct Agent {
    pub talks: Talks,
    keys: Keys,
    requests: Requests,
    tries: Tries,
    loans: Loans,
    /// The network with the last report of a wrong certificate, and its time.
    report: Arc<Mutex<Option<(String, SystemTime)>>>,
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
        Self {
            talks,
            keys,
            requests: Requests::default(),
            tries: Tries::default(),
            loans: Loans::default(),
            report: Arc::default(),
        }
    }

    /// Has the password of a connection ready for the next request of `NetworkManager`.
    pub fn lend(&self, id: &str, password: Secret) {
        let mut loans = self.loans.lock().unwrap_or_else(PoisonError::into_inner);
        loans.insert(id.to_owned(), Some(password));
    }

    pub fn take_back(&self, id: &str) {
        self.loans.lock().unwrap_or_else(PoisonError::into_inner).remove(id);
    }

    /// Returns the password for the first login, or an error if it did not work.
    fn borrow(&self, request: &Request<'_>) -> Option<Result<Secret, Error>> {
        let mut loans = self.loans.lock().unwrap_or_else(PoisonError::into_inner);
        let password = loans.get_mut(&request.id)?.take();
        Some(password.filter(|_| !request.has(IS_NEW)).ok_or_else(refused))
    }

    /// Returns the last start of a connection if it has not ended yet. A new request then means that the login failed, because
    /// `NetworkManager` does not say this.
    fn last(&self, id: &str) -> Option<Try> {
        let last = self.tries.lock().unwrap_or_else(PoisonError::into_inner).remove(id);
        last.filter(|last| !last.end.is_canceled())
    }

    /// Reports that the check of a certificate failed. Another password would not help, so no dialog opens. The panel also
    /// requests a new password after this failure, and then the same report does not appear twice.
    pub async fn report_certificate(&self, name: &str) {
        if !self.has_report(name) {
            self.notify(name, &format!("{}.", Refusal::Certificate.of_saved())).await;
        }
    }

    /// Returns true if the last report was about this network and a short time ago. Then notes a new one.
    fn has_report(&self, name: &str) -> bool {
        let now = SystemTime::now();
        let mut report = self.report.lock().unwrap_or_else(PoisonError::into_inner);
        let last = report.replace((name.to_owned(), now));
        last.is_some_and(|(last, time)| last == name && now < time + RECENT)
    }

    pub async fn notify(&self, name: &str, text: &str) {
        if let Err(error) = Notice::show(&self.keys.bus, name, text, "").await {
            eprintln!("Could not show a notification: {error}");
        }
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
        let details = connection.get(&request.group).cloned().unwrap_or_default();
        match request.group.as_str() {
            TUNNEL => return self.find_tunnel(request, &details).await,
            ACCOUNT => return self.find_account(request, &details).await,
            _ => {}
        }
        let missing = || Error::NoSecrets("The keyring has no password of this network".into());
        if request.has(IS_NEW) {
            return Err(missing());
        }
        let saved = self.saved(&request.id, &request.group).await?;
        if saved.is_empty() {
            return Err(missing());
        }
        saved.into_iter().map(owned).collect()
    }

    /// Finds the password of a Wi-Fi network or a cable with an account.
    async fn find_account(
        &self,
        request: &Request<'_>,
        details: &Properties,
    ) -> Result<Properties, Error> {
        let (key, label) = account_password(details);
        let answer = |secret: Secret| Ok(Properties::from([owned((key.to_owned(), secret))?]));
        if let Some(loan) = self.borrow(request) {
            return loan.and_then(answer);
        }
        let last = self.last(&request.id);
        let is_again = last.is_some() || request.has(IS_NEW);
        if !is_again {
            match self.saved(&request.id, ACCOUNT).await {
                Ok(mut saved) => {
                    if let Some(secret) = saved.remove(key) {
                        self.follow(request, Plan::default());
                        return answer(secret);
                    }
                }
                Err(error) => eprintln!("Could not read the keyring: {}", reason(&error)),
            }
        }
        // For a cable, the request after a failure does not have the flag for a question.
        if !request.has(MAY_ASK) && !request.has(IS_NEW) {
            return Err(Error::NoSecrets("The user has to type a password".into()));
        }
        let mut warning = "";
        if is_again {
            let refusal = Refusal::since(last.map(|last| last.start)).await;
            warning = refusal.of_saved();
            if refusal == Refusal::Certificate {
                self.report_certificate(&request.name).await;
                return Err(refused());
            }
        }
        if !request.has(BY_USER) {
            let words =
                if is_again { "This network refused the saved password." } else { NEEDS_PASSWORD };
            self.announce(&request.name, words).await?;
        }
        let user = details.get("identity").and_then(text_of).unwrap_or_default();
        let item = Field { label: label.into(), is_secret: true, ..Field::default() };
        let question = Fields { text: account_text(&user), items: vec![item], ..Fields::default() };
        let texts = self.open(&request.name, warning, question).await?;
        let secret = texts.into_iter().next().unwrap_or_default();
        let flags = details.get(&format!("{key}-flags"));
        let is_own = flags.is_some_and(|flags| u32::try_from(flags) == Ok(IN_AGENT));
        let label = format!("Network secret for {}/{ACCOUNT}/{key}", request.name);
        let secrets = is_own.then(|| (key.to_owned(), label, secret.clone()));
        let secrets = secrets.into_iter().collect();
        self.follow(request, Plan { names: vec![key.into()], secrets, has_report: true });
        answer(secret)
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
            self.announce(&request.name, TUNNEL_NEEDS_PASSWORD).await?;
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
                self.announce(&request.name, TUNNEL_NEEDS_PASSWORD).await?;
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
            let labeled = |(key, secret)| {
                let label = format!("VPN {key} {end}");
                (key, label, secret)
            };
            let secrets = new.into_iter().map(labeled).collect();
            self.follow(request, Plan { names, secrets, has_report: true });
        }
        let all = all.into_iter().map(|(name, secret)| (name, secret.0));
        let all: HashMap<String, String> = all.collect();
        Ok(Properties::from([("secrets".into(), Variant::from(all).try_into()?)]))
    }

    /// Opens the dialog, and returns the names of the fields with their texts.
    async fn ask(&self, request: &Request<'_>, form: Form) -> Result<Vec<(String, Secret)>, Error> {
        let (names, mut items): (Vec<String>, Vec<Field>) = form.missing.into_iter().unzip();
        let is_again = self.last(&request.id).is_some_and(|last| last.names == names);
        if let ([field], true) = (items.as_mut_slice(), is_again || request.has(IS_NEW)) {
            field.value = Secret::default();
        }
        let warning = if is_again { "The server refused the login" } else { "" };
        let question = Fields { text: limited(&form.text), items, ..Fields::default() };
        let texts = self.open(&request.name, warning, question).await?;
        Ok(names.into_iter().zip(texts).collect())
    }

    /// Opens the dialog for a connection with this name, and returns the texts of its fields.
    async fn open(
        &self,
        name: &str,
        warning: &str,
        question: Fields,
    ) -> Result<Vec<Secret>, Error> {
        let (heading, accept) = (limited(&heading(name)), CONNECT.into());
        let question = Fields { heading, warning: warning.into(), accept, ..question };
        match self.talks.start().ask(Question::Fields(question)).await {
            Ok(Answer::Fields { texts, .. }) => Ok(texts),
            Err(Silence::Replaced) => Err(replaced()),
            Ok(_) | Err(Silence::Refused) => Err(refused()),
        }
    }

    /// Asks with a notification first, because the user has not started the connection. The dialog would interrupt the work.
    async fn announce(&self, name: &str, text: &str) -> Result<(), Error> {
        let notice = Notice::show(&self.keys.bus, name, text, CONNECT).await;
        let mut notice = notice.map_err(|_| refused())?;
        if notice.is_clicked().await { Ok(()) } else { Err(refused()) }
    }

    /// Follows a connection until it works. Then it saves the new passwords, because they can be wrong before.
    fn follow(&self, request: &Request<'_>, plan: Plan) {
        let (end, newer) = oneshot::channel();
        let start = SystemTime::now();
        let id = request.id.clone();
        let mut tries = self.tries.lock().unwrap_or_else(PoisonError::into_inner);
        tries.insert(id.clone(), Try { names: plan.names, start, end });
        drop(tries);
        let (agent, bus) = (self.clone(), request.bus.clone());
        let (path, name) = (request.path.to_owned(), request.name.clone());
        let group = request.group.clone();
        background(async move {
            match unless(newer, join::follow(&bus, &path)).await {
                Some(Ok(true)) => {}
                None | Some(Ok(false)) => return,
                Some(Err(failure)) => {
                    let has_reason = group == ACCOUNT && failure.needs_password;
                    let text = if has_reason {
                        Refusal::since(Some(start)).await.of_saved().into()
                    } else {
                        failure.text
                    };
                    if plan.has_report {
                        agent.notify(&name, &format!("{text}.")).await;
                    }
                    return;
                }
            }
            for (key, label, secret) in plan.secrets {
                let attributes = attributes(&id, &group, &key);
                if let Err(error) = agent.keys.save(&label, &attributes, &secret).await {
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

pub fn heading(name: &str) -> String {
    format!("Connect to “{name}”")
}

/// Returns the text of the dialog for a saved account.
pub fn account_text(user: &str) -> String {
    if user.is_empty() { String::new() } else { limited(&format!("The username is {user}.")) }
}

/// Returns the name of the password in the settings of an account, and the label of its field.
pub fn account_password(details: &Properties) -> (&'static str, &'static str) {
    let methods: Vec<String> = get(details, "eap").unwrap_or_default();
    match methods.first().map(String::as_str) {
        Some("tls") => ("private-key-password", "Password of the private key"),
        _ => ("password", "Password"),
    }
}

fn owned((name, secret): (String, Secret)) -> Result<(String, OwnedVariant), Error> {
    Ok((name, OwnedVariant::try_from(Variant::from(secret.0))?))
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
    flags.parse::<u32>().is_ok_and(|flags| flags & IN_AGENT != 0)
}

/// Returns the passwords of a connection that the agent has to save, each with its group and its key.
fn own_secrets(connection: &Settings) -> Vec<(String, String, Secret)> {
    let mut own = Vec::new();
    for (group, values) in connection {
        for (key, value) in values {
            let flags = values.get(&format!("{key}-flags"));
            if flags.is_some_and(|flags| u32::try_from(flags).is_ok_and(|it| it & IN_AGENT != 0))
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

    #[test]
    fn a_certificate_has_the_password_of_its_key() {
        let details = |method: &str| {
            Properties::from([("eap".into(), owned(Variant::from(vec![method.to_owned()])))])
        };
        assert_eq!(account_password(&details("tls")).0, "private-key-password");
        assert_eq!(account_password(&details("peap")).0, "password");
        assert_eq!(account_password(&Properties::new()).0, "password");
    }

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
            ("psk-flags".into(), owned(IN_AGENT.into())),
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
