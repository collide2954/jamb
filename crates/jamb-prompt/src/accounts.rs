//! The dialog for the account of a Wi-Fi network, such as `eduroam`. The panel for the network requests it if a network
//! is new, or if it refused the saved password. For a missing password, `NetworkManager` asks the agent.
//!
//! During the first login, the password is not saved, and `NetworkManager` requests it from the agent. It then reports a wrong
//! one at once. With a saved password, it would send the same one again and again for more than a minute, which can lock the
//! account.

use std::collections::HashSet;
use std::fs;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use jamb_status::join::{
    self, ACCOUNT, Account, DIALOG, DIALOG_PATH, Failure, IN_AGENT, IN_PROGRAM, NOT_SAVED,
};
use jamb_status::networks::{get, read_settings};
use jamb_status::reason;
use zbus::{Connection, OwnedObjectPath, OwnedVariant, fdo, interface};

use crate::bus::{PROPERTIES, call};
use crate::login::{Refusal, domain_of};
use crate::network::{self, NAME, account_password};
use crate::talk::{Silence, Talk};
use crate::wait::{background, unless};
use crate::wire::{Answer, Field, Fields, Question, Secret, limited};

const POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";

/// The path that means that there is no saved connection.
const NONE: &str = "/";

/// The name of the password in the settings of a new network, and the label of its field.
const PASSWORD: (&str, &str) = ("password", "Password");

const NO_DOMAIN: &str = "The username needs a domain, as in name@example.org";

#[derive(Clone, Debug)]
pub struct Accounts {
    system: Connection,
    agent: network::Agent,
    /// The names of the networks with a dialog. A second click on a network opens no second one.
    open: Arc<Mutex<HashSet<String>>>,
}

/// A network in range.
#[derive(Debug)]
struct Network {
    name: String,
    ssid: Vec<u8>,
    device: OwnedObjectPath,
    point: OwnedObjectPath,
}

/// The saved connection to a network.
#[derive(Debug)]
struct Saved {
    path: OwnedObjectPath,
    id: String,
    user: String,
    /// The name of the password in the settings, and the label of its field.
    password: (&'static str, &'static str),
    /// The number for who has the password.
    owner: u32,
}

/// Offers the service for the panel.
pub async fn serve(
    desk: &Connection,
    system: Connection,
    agent: network::Agent,
) -> zbus::Result<()> {
    let accounts = Accounts { system, agent, open: Arc::default() };
    desk.object_server().at(DIALOG_PATH, accounts).await?;
    desk.request_name(DIALOG).await
}

#[interface(name = "io.github.collide2954.Jamb.Accounts")]
impl Accounts {
    /// Opens the dialog for the account of a network, and connects to it. A saved connection has just failed because of its
    /// password.
    async fn connect(
        &self,
        device: OwnedObjectPath,
        point: OwnedObjectPath,
        profile: OwnedObjectPath,
    ) -> fdo::Result<()> {
        let failed = |error: zbus::Error| fdo::Error::Failed(reason(&error));
        let body = (POINT, "Ssid");
        let ssid: zbus::Result<OwnedVariant> =
            call(&self.system, (NAME, &point, PROPERTIES), "Get", &body).await;
        let ssid = ssid.ok().and_then(|ssid| Vec::<u8>::try_from(ssid).ok());
        let ssid = ssid.ok_or_else(|| fdo::Error::Failed("The network is out of range".into()))?;
        let name = String::from_utf8_lossy(&ssid).trim().to_owned();
        let saved = if profile.as_str() == NONE {
            None
        } else {
            Some(self.read(profile).await.map_err(failed)?)
        };
        let network = Network { name: name.clone(), ssid, device, point };
        if self.change(|open| open.insert(name.clone())) {
            let accounts = self.clone();
            background(async move {
                match saved {
                    Some(saved) => accounts.renew(&network, &saved).await,
                    None => accounts.add(&network).await,
                }
                accounts.change(|open| open.remove(&name));
            });
        }
        Ok(())
    }
}

impl Accounts {
    fn change<T>(&self, change: impl FnOnce(&mut HashSet<String>) -> T) -> T {
        change(&mut self.open.lock().unwrap_or_else(PoisonError::into_inner))
    }

    async fn read(&self, path: OwnedObjectPath) -> zbus::Result<Saved> {
        let settings = read_settings(&self.system, &path).await?;
        let text = |group: &str, name: &str| settings.get(group).and_then(|it| get(it, name));
        let account = settings.get(ACCOUNT).cloned().unwrap_or_default();
        let password = account_password(&account);
        Ok(Saved {
            id: text("connection", "uuid").unwrap_or_default(),
            user: text(ACCOUNT, "identity").unwrap_or_default(),
            owner: get(&account, &format!("{}-flags", password.0)).unwrap_or(IN_PROGRAM),
            password,
            path,
        })
    }

    /// Repeats the question for the account of a new network until it works, and saves the network then.
    async fn add(&self, network: &Network) {
        let talk = self.agent.talks.start();
        let (mut user, mut password) = (String::new(), Secret::default());
        let mut warning = String::new();
        loop {
            let value = Secret(user.clone());
            let name = Field { label: "Username".into(), value, ..Field::default() };
            let items = vec![name, field(PASSWORD.1, password)];
            let text =
                "The username includes the domain of your institution, as in name@example.org.";
            let Ok(texts) = ask(&talk, network, text, warning, items).await else {
                return;
            };
            let mut texts = texts.into_iter();
            texts.next().unwrap_or_default().0.trim().clone_into(&mut user);
            password = texts.next().unwrap_or_default();
            let Some(domain) = domain_of(&user) else {
                warning = NO_DOMAIN.into();
                continue;
            };
            let id = match fs::read_to_string("/proc/sys/kernel/random/uuid") {
                Ok(id) => id.trim().to_owned(),
                Err(error) => {
                    warning = format!("Could not make a number for the network: {error}");
                    continue;
                }
            };
            let account = Account { id: &id, user: &user, domain: &domain };
            let place = (&network.device, &network.point);
            let login = join::connect_account(&self.system, &network.ssid, account, place);
            let start = SystemTime::now();
            match self.attempt(&talk, &id, &password, login).await {
                Some(Ok(true)) => {
                    drop(talk);
                    let saved = join::find(&self.system, &id).await;
                    let saved = match saved {
                        Ok(path) => self.keep(&path, PASSWORD.0, IN_AGENT, Some(&password)).await,
                        Err(error) => Err(error),
                    };
                    if let Err(error) = saved {
                        let text = format!("Could not save the password: {}.", reason(&error));
                        self.agent.notify(&network.name, &text).await;
                    }
                    return;
                }
                result => {
                    // It would only try the same password again.
                    if let Err(error) = join::forget(&self.system, &id).await {
                        eprintln!("Could not remove a network: {}", reason(&error));
                    }
                    let Some(Err(failure)) = result else {
                        return;
                    };
                    warning = if failure.needs_password {
                        Refusal::since(Some(start)).await.of_new(&domain)
                    } else {
                        failure.text
                    };
                    password = Secret::default();
                }
            }
        }
    }

    /// Repeats the question for the new password of a saved network until it works.
    async fn renew(&self, network: &Network, saved: &Saved) {
        let refusal = Refusal::since(None).await;
        if refusal == Refusal::Certificate {
            self.agent.report_certificate(&network.name).await;
            return;
        }
        let talk = self.agent.talks.start();
        let mut warning = refusal.of_saved().to_owned();
        let mut has_changed = false;
        let (name, label) = saved.password;
        loop {
            let text = network::account_text(&saved.user);
            let items = vec![field(label, Secret::default())];
            let Ok(texts) = ask(&talk, network, &text, warning, items).await else {
                break;
            };
            let password = texts.into_iter().next().unwrap_or_default();
            let start = SystemTime::now();
            has_changed = true;
            let login = async {
                self.keep(&saved.path, name, NOT_SAVED, None).await?;
                let place = (&network.device, &network.point);
                join::activate(&self.system, &saved.path, Some(place.0), place.1).await
            };
            match self.attempt(&talk, &saved.id, &password, login).await {
                Some(Ok(true)) => {
                    drop(talk);
                    let password = (saved.owner != NOT_SAVED).then_some(&password);
                    self.finish(network, saved, password).await;
                    return;
                }
                Some(Err(failure)) if failure.needs_password => {
                    warning = Refusal::since(Some(start)).await.of_saved().into();
                }
                Some(Err(failure)) => warning = failure.text,
                Some(Ok(false)) => break,
                None => {
                    if let Err(error) = join::end(&self.system, saved.path.as_str()).await {
                        eprintln!("Could not end a connection: {}", reason(&error));
                    }
                    break;
                }
            }
        }
        if has_changed {
            // The connection still has the wrong password. Without one, the next start opens the dialog at once.
            if let Err(error) = join::clear_passwords(&self.system, &saved.path).await {
                eprintln!("Could not remove a password: {}", reason(&error));
            }
            self.finish(network, saved, None).await;
        }
    }

    /// Saves the password of a network where it was before.
    async fn finish(&self, network: &Network, saved: &Saved, password: Option<&Secret>) {
        let name = saved.password.0;
        if let Err(error) = self.keep(&saved.path, name, saved.owner, password).await {
            let text = format!("Could not save the password: {}.", reason(&error));
            self.agent.notify(&network.name, &text).await;
        }
    }

    /// Waits for a login, for which the agent has the password. The result is empty if the user has closed the dialog.
    async fn attempt(
        &self,
        talk: &Talk,
        id: &str,
        password: &Secret,
        login: impl Future<Output = Result<bool, Failure>>,
    ) -> Option<Result<bool, Failure>> {
        self.agent.lend(id, password.clone());
        let result = unless(talk.closed(), login).await;
        self.agent.take_back(id);
        result
    }

    /// Changes who has the password of a connection. If this is the agent, it receives the password for the keyring.
    async fn keep(
        &self,
        profile: &OwnedObjectPath,
        name: &str,
        owner: u32,
        password: Option<&Secret>,
    ) -> zbus::Result<()> {
        let password = password.map(|password| password.0.as_str());
        join::change_password(&self.system, profile, (ACCOUNT, name, owner), password).await
    }
}

fn field(label: &str, value: Secret) -> Field {
    Field { label: label.into(), value, is_secret: true, ..Field::default() }
}

async fn ask(
    talk: &Talk,
    network: &Network,
    text: &str,
    warning: String,
    items: Vec<Field>,
) -> Result<Vec<Secret>, Silence> {
    let question = Question::Fields(Fields {
        heading: limited(&network::heading(&network.name)),
        text: limited(text),
        warning,
        items,
        accept: network::CONNECT.into(),
        ..Fields::default()
    });
    match talk.ask(question).await? {
        Answer::Fields { texts, .. } => Ok(texts),
        _ => Err(Silence::Refused),
    }
}
