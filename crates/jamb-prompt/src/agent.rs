//! The program that always runs. It receives the requests, and starts a dialog for each one.
//!
//! It opens no window itself, so it needs little memory. The passwords of administrators and of the keyring never reach it
//! in a readable form. Those of networks and drives do, because their services want the answer from this program itself.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::{env, thread};

use anyhow::{Context, Result};
use futures::channel::mpsc::{UnboundedSender, unbounded};
use futures::channel::oneshot;
use futures::future;
use futures::stream::{self, SelectAll, Stream, StreamExt};
use zbus::Connection;
use zbus::connection::Builder;

use crate::DIALOG;
use crate::accounts;
use crate::bus::{call_bus, follow};
use crate::drives::{self, Desk};
use crate::exchange::Key;
use crate::keys::Keys;
use crate::mounts::{self, Handler};
use crate::network;
use crate::polkit;
use crate::program::Program;
use crate::prompter::{self, Call, Method, Session};
use crate::queue::{Client, Queue, Work};
use crate::talk::Talks;
use crate::wait::background;
use crate::wire::{Answer, Question, Rights};

/// The environment variable with the Wayland socket for the components of Jamb. The dialog needs it, but the other programs
/// that this one starts need the usual socket.
const DISPLAY: &str = "JAMB_COMPONENTS_DISPLAY";

#[derive(Debug)]
pub enum Event {
    Rights {
        rights: Rights,
        answer: oneshot::Sender<bool>,
    },
    /// polkit does not need the answer to the request with this number any more.
    Withdraw(String),
    Call(Call),
    /// A part of this program has a question.
    Ask {
        talk: u64,
        question: Question,
        answer: oneshot::Sender<Option<Answer>>,
    },
    /// Reports to a part of this program when the user closes the dialog of a talk during a check.
    Follow {
        talk: u64,
        closed: oneshot::Sender<()>,
    },
    /// The talk with this number has ended.
    HangUp(u64),
    /// A dialog has sent an answer.
    Answer(u64, Answer),
    /// A dialog has ended.
    End(u64),
    /// A client has left the session bus.
    Leave(String),
    /// The service of polkit has another name on the bus. An empty one means that it has ended.
    Polkit(String),
}

type Events = Pin<Box<dyn Stream<Item = Event> + Send>>;

/// The process with the open dialog.
struct Dialog {
    process: Child,
    input: ChildStdin,
}

impl Dialog {
    fn start(
        program: &Path,
        number: u64,
        question: &Question,
        events: UnboundedSender<Event>,
    ) -> Result<Self> {
        let mut command = Command::new(program);
        command.arg(DIALOG).stdin(Stdio::piped()).stdout(Stdio::piped());
        if let Some(display) = env::var_os(DISPLAY) {
            command.env("WAYLAND_DISPLAY", display);
        }
        let mut process = command.spawn().context("Could not start the dialog")?;
        let input = process.stdin.take().context("The input of the dialog is missing")?;
        let output = process.stdout.take().context("The output of the dialog is missing")?;
        thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                match serde_json::from_str(&line) {
                    Ok(answer) => _ = events.unbounded_send(Event::Answer(number, answer)),
                    Err(error) => eprintln!("The dialog sent an unknown answer: {error}"),
                }
            }
            let _ = events.unbounded_send(Event::End(number));
        });
        let mut dialog = Self { process, input };
        dialog.show(question)?;
        Ok(dialog)
    }

    fn show(&mut self, question: &Question) -> Result<()> {
        let line = serde_json::to_string(question)?;
        writeln!(self.input, "{line}").context("The dialog has ended")
    }
}

impl Drop for Dialog {
    fn drop(&mut self) {
        // It can have ended by itself.
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

struct Agent {
    /// The path of the program with the dialog.
    program: PathBuf,
    session: Connection,
    /// Without the system bus, only the keyring can ask.
    system: Option<Connection>,
    /// The name of the service of polkit that knows this program.
    authority: Option<String>,
    events: UnboundedSender<Event>,
    queue: Queue,
    dialog: Option<Dialog>,
    /// The requests of polkit that wait for their answer.
    rights: HashMap<String, oneshot::Sender<bool>>,
    /// The questions of the talks that wait for their answer.
    talks: HashMap<u64, oneshot::Sender<Option<Answer>>>,
    /// The talks whose dialog must not close unseen.
    closings: HashMap<u64, oneshot::Sender<()>>,
    clients: Vec<(Client, Session)>,
    /// The clients whose end the program follows.
    followed: HashSet<String>,
}

pub fn run() -> Result<()> {
    zbus::block_on(async {
        let (events, received) = unbounded();
        let talks = Talks::new(events.clone());
        let keys = connect_desk(&talks).await?;
        let networks = network::Agent::new(talks.clone(), keys.clone());
        let system = connect_system(events.clone(), networks.clone()).await;
        if let Err(error) = &system {
            eprintln!("No program can get the rights of an administrator: {error:#}");
        }
        let (system, polkit) = system.ok().unzip();
        let authority = match &system {
            Some(bus) => register(bus).await,
            None => None,
        };
        let session = Builder::session().build().await.context("Could not find the session bus")?;
        // A client can ask as soon as the program has the name of the service.
        let calls = prompter::calls(&session).map(Event::Call).boxed();
        let name = session.request_name(prompter::NAME).await;
        name.context("Could not offer the service for the keyring")?;
        if let Some(system) = system.clone() {
            if let Err(error) = accounts::serve(&keys.bus, system.clone(), networks).await {
                eprintln!("Could not offer the service for the accounts of networks: {error}");
            }
            start_drives(Desk { system, keys, talks });
        }
        let program = env::current_exe().context("The path of the program is missing")?;
        let mut agent = Agent::new(program, session, events);
        (agent.system, agent.authority) = (system, authority);
        let sources = [received.boxed(), calls].into_iter().chain(polkit);
        agent.run(stream::select_all(sources)).await;
        Ok(())
    })
}

/// Connects to the session bus for the drives and the networks. The service for the keyring has a connection of its own, on
/// which it reads all calls itself.
async fn connect_desk(talks: &Talks) -> Result<Keys> {
    let handler = Handler::new(talks.clone());
    let bus = Builder::session().serve_at(mounts::PATH, handler).build().await;
    let bus = bus.context("Could not find the session bus")?;
    if let Err(error) = bus.request_name(mounts::NAME).await {
        // Apps then show dialogs of their own.
        eprintln!("Could not offer the service for the passwords of drives: {error}");
    }
    Ok(Keys { bus })
}

/// Mounts the drives in a thread of its own. The rest works without it.
fn start_drives(desk: Desk) {
    background(async {
        if let Err(error) = drives::run(desk).await {
            eprintln!("Jamb does not mount drives any more: {error:#}");
        }
    });
}

/// Connects to polkit and to `NetworkManager`, and follows the service of polkit.
async fn connect_system(
    events: UnboundedSender<Event>,
    networks: network::Agent,
) -> Result<(Connection, Events)> {
    let agent = polkit::Agent { events };
    let bus = Builder::system().serve_at(polkit::PATH, agent);
    let bus = bus.serve_at(network::PATH, networks.clone()).build().await?;
    let task = network::serve(bus.clone(), networks);
    let task = async {
        if let Err(error) = task.await {
            eprintln!("Could not follow NetworkManager: {error}");
        }
    };
    background(task);
    let changes = follow(&bus, polkit::NAME).await?.map(Event::Polkit).boxed();
    Ok((bus, changes))
}

/// Registers for the questions of polkit, and returns the name of its service.
async fn register(bus: &Connection) -> Option<String> {
    if let Err(error) = polkit::register(bus).await {
        eprintln!("Could not register for the questions of polkit: {error}");
        return None;
    }
    call_bus(bus, "GetNameOwner", polkit::NAME).await.ok()
}

impl Agent {
    fn new(program: PathBuf, session: Connection, events: UnboundedSender<Event>) -> Self {
        Self {
            program,
            session,
            system: None,
            authority: None,
            events,
            queue: Queue::default(),
            dialog: None,
            rights: HashMap::new(),
            talks: HashMap::new(),
            closings: HashMap::new(),
            clients: Vec::new(),
            followed: HashSet::new(),
        }
    }

    async fn run(mut self, mut events: SelectAll<Events>) {
        while let Some(event) = events.next().await {
            if let Some(leaves) = self.handle(event).await {
                events.push(leaves);
            }
            for work in self.queue.work() {
                self.work(work).await;
            }
        }
    }

    /// Handles an event. The result is a stream with the end of a new client.
    async fn handle(&mut self, event: Event) -> Option<Events> {
        match event {
            Event::Rights { rights, answer } => {
                self.rights.insert(rights.cookie.clone(), answer);
                self.queue.ask(rights.cookie.clone(), Question::Rights(rights));
            }
            Event::Withdraw(cookie) => {
                self.rights.remove(&cookie);
                self.queue.withdraw(&cookie);
            }
            Event::Call(call) => {
                let (result, leaves) = self.call(call.client, call.method).await;
                prompter::finish(&self.session, &call.message, result).await;
                return leaves;
            }
            Event::Ask { talk, question, answer } => {
                self.talks.insert(talk, answer);
                self.queue.say(talk, question);
            }
            Event::Follow { talk, closed } => {
                if self.queue.is_closed(talk) {
                    let _ = closed.send(());
                } else {
                    self.closings.insert(talk, closed);
                }
            }
            Event::HangUp(talk) => {
                self.talks.remove(&talk);
                self.closings.remove(&talk);
                self.queue.hang_up(talk);
            }
            Event::Answer(number, answer) => self.queue.answer(number, answer),
            Event::End(number) => self.queue.end(number),
            Event::Leave(name) => {
                self.followed.remove(&name);
                self.clients.retain(|(client, _)| client.name != name);
                self.queue.leave(&name);
            }
            // The registration has started the service, or it was already there.
            Event::Polkit(owner) if self.authority.as_ref() == Some(&owner) => {}
            Event::Polkit(owner) => {
                self.rights.clear();
                self.queue.withdraw_all();
                self.authority = match &self.system {
                    Some(bus) if !owner.is_empty() => register(bus).await,
                    _ => None,
                };
            }
        }
        None
    }

    async fn call(
        &mut self,
        client: Client,
        method: Method,
    ) -> (Result<(), &'static str>, Option<Events>) {
        let result = match method {
            Method::Begin => match (self.queue.begin(client.clone()), Key::new()) {
                (Ok(()), Ok(key)) => {
                    let program = self.program_of(&client.name).await;
                    let leaves = self.follow_client(&client.name).await;
                    self.clients.push((client, Session::new(key, program)));
                    return (Ok(()), leaves);
                }
                (Ok(()), Err(error)) => {
                    eprintln!("{error:#}");
                    self.queue.stop(&client);
                    Err("Could not make a key")
                }
                (Err(reason), _) => Err(reason),
            },
            Method::Perform { kind, changes, exchange } => {
                let session = self.clients.iter_mut().find(|(other, _)| *other == client);
                session.ok_or("The questions have not begun").and_then(|(_, session)| {
                    let question = session.question(&kind, changes, exchange);
                    self.queue.perform(&client, Question::Keyring(Box::new(question)))
                })
            }
            Method::Stop => {
                self.queue.stop(&client);
                Ok(())
            }
        };
        (result, None)
    }

    async fn program_of(&self, name: &str) -> Option<Program> {
        // Only a bus can answer this.
        if name.is_empty() {
            return None;
        }
        let process = call_bus(&self.session, "GetConnectionUnixProcessID", name).await;
        Program::of(process.ok()?)
    }

    async fn follow_client(&mut self, name: &str) -> Option<Events> {
        if !self.followed.insert(name.to_owned()) {
            return None;
        }
        let changes = match follow(&self.session, name).await {
            Ok(changes) => changes,
            Err(error) => {
                eprintln!("Could not follow a client: {error}");
                return None;
            }
        };
        // The stream ends with its first event, because a bus uses each name only once.
        let name = name.to_owned();
        Some(
            changes
                .filter(|owner| future::ready(owner.is_empty()))
                .take(1)
                .map(move |_| Event::Leave(name.clone()))
                .boxed(),
        )
    }

    async fn work(&mut self, work: Work) {
        match work {
            Work::Open(number, question) => {
                match Dialog::start(&self.program, number, &question, self.events.clone()) {
                    Ok(dialog) => self.dialog = Some(dialog),
                    Err(error) => {
                        eprintln!("{error:#}");
                        let _ = self.events.unbounded_send(Event::End(number));
                    }
                }
            }
            Work::Show(question) => {
                // A dialog that has ended reports this itself.
                if let Some(Err(error)) = self.dialog.as_mut().map(|dialog| dialog.show(&question))
                {
                    eprintln!("{error:#}");
                }
            }
            Work::Close => self.dialog = None,
            Work::Finish { cookie, right } => {
                if let Some(answer) = self.rights.remove(&cookie) {
                    let _ = answer.send(right);
                }
            }
            Work::Tell(talk, answer) => {
                if let Some(waiting) = self.talks.remove(&talk) {
                    let _ = waiting.send(answer);
                }
            }
            Work::Leave(talk) => {
                if let Some(closed) = self.closings.remove(&talk) {
                    let _ = closed.send(());
                }
            }
            Work::Reply(client, reply) => {
                let session = self.clients.iter().find(|(other, _)| *other == client);
                if let Some((_, session)) = session
                    && let Err(error) =
                        prompter::reply(&self.session, &client, session, reply).await
                {
                    eprintln!("Could not answer a client: {error:#}");
                }
            }
            Work::End(client) => {
                self.clients.retain(|(other, _)| *other != client);
                if let Err(error) = prompter::end(&self.session, &client).await {
                    eprintln!("Could not answer a client: {error:#}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixStream;

    use tempfile::TempDir;
    use zbus::MessageStream;
    use zbus::message::Type;
    use zbus::{Guid, ObjectPath, OwnedVariant, Variant, block_on};

    use super::*;

    type Ready = (String, HashMap<String, OwnedVariant>, String);
    /// A message for a client: the name of the method and its values. The end of a call has an empty name.
    type Received = (String, Option<Ready>);

    /// Starts the program with a script as its dialog. It is directly connected to a client, without a bus.
    async fn start(script: &str) -> (Connection, impl Stream<Item = Received> + Unpin, TempDir) {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("dialog");
        fs::write(&program, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&program, Permissions::from_mode(0o700)).unwrap();
        let (one, other) = UnixStream::pair().unwrap();
        let service = Builder::unix_stream(one).server(Guid::generate()).p2p().build();
        let client = Builder::unix_stream(other).p2p().build();
        let (service, client) = future::try_join(service, client).await.unwrap();
        let (events, received) = unbounded();
        let calls = prompter::calls(&service).map(Event::Call).boxed();
        let messages = MessageStream::from(&client).map(|message| {
            let message = message.unwrap();
            let header = message.header();
            match header.message_type() {
                Type::MethodReturn => (String::new(), None),
                Type::MethodCall => {
                    let name = header.member().unwrap().to_string();
                    (name, message.body().deserialize().ok())
                }
                other => panic!("{other:?}"),
            }
        });
        let agent = Agent::new(program, service, events);
        thread::spawn(move || block_on(agent.run(stream::select_all([received.boxed(), calls]))));
        (client, messages.boxed(), folder)
    }

    async fn call<B: serde::Serialize + zbus::Type>(client: &Connection, method: &str, body: &B) {
        let message = zbus::Message::method_call(prompter::PATH, method)
            .interface("org.gnome.keyring.internal.Prompter")
            .build(body)
            .unwrap();
        client.send(&message).await.unwrap();
    }

    fn path() -> ObjectPath<'static> {
        "/prompt".try_into().unwrap()
    }

    #[test]
    fn a_client_receives_an_answer_after_the_end_of_its_call() {
        block_on(async {
            let answer = r#"{"Yes":{"exchange":"encrypted","chosen":true,"strength":3}}"#;
            let script = format!("read line; echo '{answer}'; read line; exit");
            let (client, mut messages, _folder) = start(&script).await;
            call(&client, "BeginPrompting", &path()).await;
            assert_eq!(messages.next().await.unwrap().0, "");
            let (name, ready) = messages.next().await.unwrap();
            let (reply, properties, exchange) = ready.unwrap();
            assert_eq!((name.as_str(), reply.as_str(), properties.len()), ("PromptReady", "", 0));
            assert!(exchange.contains("[sx-aes-1]"), "{exchange}");

            let properties = HashMap::from([("message", Variant::from("Unlock"))]);
            call(&client, "PerformPrompt", &(path(), "password", properties, exchange)).await;
            assert_eq!(messages.next().await.unwrap().0, "");
            let (name, ready) = messages.next().await.unwrap();
            let (reply, properties, exchange) = ready.unwrap();
            assert_eq!((name.as_str(), reply.as_str()), ("PromptReady", "yes"));
            assert_eq!(exchange, "encrypted");
            // Each value is in a second variant.
            let chosen = Variant::Variant(Box::new(Variant::from(true)));
            assert_eq!(*properties["choice-chosen"], chosen);
            let strength = Variant::Variant(Box::new(Variant::from(3)));
            assert_eq!(*properties["password-strength"], strength);

            call(&client, "StopPrompting", &path()).await;
            assert_eq!(messages.next().await.unwrap().0, "");
            assert_eq!(messages.next().await.unwrap().0, "PromptDone");
        });
    }

    #[test]
    fn a_dialog_that_ends_is_a_refusal() {
        block_on(async {
            let (client, messages, _folder) = start("exit 1").await;
            call(&client, "BeginPrompting", &path()).await;
            let properties = HashMap::<&str, Variant<'_>>::new();
            call(&client, "PerformPrompt", &(path(), "confirm", properties, "")).await;
            let replies: Vec<Received> = messages.take(4).collect().await;
            let replies: Vec<String> =
                replies.into_iter().filter_map(|(_, ready)| Some(ready?.0)).collect();
            assert_eq!(replies, ["", "no"]);
        });
    }
}
