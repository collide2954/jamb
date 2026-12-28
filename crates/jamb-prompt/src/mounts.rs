//! The service `org.gtk.MountOperationHandler`, from which apps in GTK request the password of an encrypted drive. They also
//! ask here what to do with a drive that a program still uses. GTK defines the service.

#![expect(clippy::used_underscore_binding, reason = "The macro for services uses all arguments")]

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use zbus::message::Header;
use zbus::{Connection, Variant, fdo, interface};

use crate::bus::{call_bus, end_of};
use crate::program::Program;
use crate::talk::{Silence, Talk, Talks};
use crate::wait::background;
use crate::wire::{Answer, Buttons, Field, Fields, Question, limited};

pub const NAME: &str = "org.gtk.MountOperationHandler";
pub const PATH: &str = "/org/gtk/MountOperationHandler";

/// The numbers of `GAskPasswordFlags`.
const CAN_SAVE: u32 = 1 << 3;
const IS_TRUECRYPT: u32 = 1 << 5;

/// The numbers of `GMountOperationResult`.
const HANDLED: u32 = 0;
const ABORTED: u32 = 1;
const UNHANDLED: u32 = 2;

/// The numbers of `GPasswordSave`.
const SAVE_NEVER: u32 = 0;
const SAVE_ALWAYS: u32 = 2;

type Response = (u32, HashMap<&'static str, Variant<'static>>);

/// A question of an app that has not ended yet.
#[derive(Debug)]
struct Open {
    /// The name of the app on the bus.
    app: String,
    /// The name of the question, which the app chooses.
    name: String,
    talk: Arc<Talk>,
    /// The user has answered, and the app uses the answer.
    is_answered: bool,
}

impl Drop for Open {
    fn drop(&mut self) {
        // The call of the app can still wait for the answer, and it also has the talk.
        self.talk.end();
    }
}

#[derive(Clone, Debug)]
pub struct Handler {
    talks: Talks,
    open: Arc<Mutex<Vec<Open>>>,
}

impl Handler {
    pub fn new(talks: Talks) -> Self {
        Self { talks, open: Arc::default() }
    }

    fn change<T>(&self, change: impl FnOnce(&mut Vec<Open>) -> T) -> T {
        change(&mut self.open.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Returns the talk of a question, and true if the app has asked it before.
    fn talk(&self, app: &str, name: &str) -> (Arc<Talk>, bool) {
        self.change(|all| {
            if let Some(open) = all.iter_mut().find(|open| open.app == app && open.name == name) {
                open.is_answered = false;
                return (open.talk.clone(), true);
            }
            let talk = Arc::new(self.talks.start());
            let (app, name) = (app.to_owned(), name.to_owned());
            all.push(Open { app, name, talk: talk.clone(), is_answered: false });
            (talk, false)
        })
    }

    /// Follows an app from its first question, because it can end without the end of its questions.
    fn follow(&self, bus: &Connection, app: &str) {
        let (handler, own, app) = (self.clone(), bus.clone(), app.to_owned());
        let task = async move {
            if let Err(error) = end_of(&own, &app).await {
                eprintln!("Could not follow an app: {error}");
            }
            handler.change(|all| all.retain(|open| open.app != app));
        };
        background(task);
    }

    async fn ask(
        &self,
        (bus, header): (&Connection, &Header<'_>),
        name: &str,
        question: impl FnOnce(bool, Option<Program>) -> Question,
        read: impl FnOnce(Answer) -> HashMap<&'static str, Variant<'static>>,
    ) -> Response {
        let app = header.sender().map_or_default(ToString::to_string);
        let is_known = self.change(|all| all.iter().any(|open| open.app == app));
        let (talk, is_again) = self.talk(&app, name);
        if !is_known {
            self.follow(bus, &app);
        }
        let process = call_bus(bus, "GetConnectionUnixProcessID", &app).await;
        let program = process.ok().and_then(Program::of);
        let answer = talk.ask(question(is_again, program)).await;
        let is_this = |open: &Open| Arc::ptr_eq(&open.talk, &talk);
        match answer {
            Ok(answer) => {
                self.change(|all| {
                    all.iter_mut()
                        .filter(|open| is_this(open))
                        .for_each(|open| open.is_answered = true);
                });
                (HANDLED, read(answer))
            }
            Err(Silence::Refused) => {
                self.change(|all| all.retain(|open| !is_this(open)));
                (ABORTED, HashMap::new())
            }
            Err(Silence::Replaced) => (UNHANDLED, HashMap::new()),
        }
    }

    /// Ends a question of an app. The app does not say which one, so the one that it has just used comes first.
    fn end(&self, app: &str) {
        self.change(|all| {
            let is_used = |open: &Open| open.app == app && open.is_answered;
            let used = all.iter().position(is_used);
            if let Some(index) = used.or_else(|| all.iter().position(|open| open.app == app)) {
                all.remove(index);
            }
        });
    }
}

/// Divides a message at its first line, which is the heading.
fn divide(message: &str) -> (String, String) {
    let (heading, text) = message.split_once('\n').unwrap_or((message, ""));
    (limited(heading.trim()), limited(text.trim()))
}

fn password_question(
    message: &str,
    flags: u32,
    is_again: bool,
    program: Option<Program>,
) -> Fields {
    let (heading, text) = divide(message);
    let is_truecrypt = flags & IS_TRUECRYPT != 0;
    let password = Field { label: "Password".into(), is_secret: true, ..Field::default() };
    let number = Field { label: "PIM number".into(), is_optional: true, ..Field::default() };
    let choices = [
        (flags & CAN_SAVE != 0, "Remember this password"),
        (is_truecrypt, "Hidden volume"),
        (is_truecrypt, "System drive of Windows"),
    ];
    Fields {
        heading,
        text,
        warning: if is_again { "Wrong password".into() } else { String::new() },
        items: if is_truecrypt { vec![password, number] } else { vec![password] },
        choices: choices
            .into_iter()
            .filter(|(exists, _)| *exists)
            .map(|(_, it)| it.into())
            .collect(),
        accept: "Unlock".into(),
        program,
    }
}

fn password_details(flags: u32, answer: Answer) -> HashMap<&'static str, Variant<'static>> {
    let Answer::Fields { texts, chosen } = answer else {
        return HashMap::new();
    };
    let mut texts = texts.into_iter().map(|text| text.0);
    let mut chosen = chosen.into_iter();
    let is_saved = flags & CAN_SAVE != 0 && chosen.next().unwrap_or_default();
    let mut details = HashMap::from([
        ("password", Variant::from(texts.next().unwrap_or_default())),
        ("password_save", Variant::from(if is_saved { SAVE_ALWAYS } else { SAVE_NEVER })),
    ]);
    if flags & IS_TRUECRYPT != 0 {
        let number = texts.next().and_then(|number| number.trim().parse().ok()).unwrap_or(0_u32);
        details.insert("pim", Variant::from(number));
        details.insert("hidden_volume", Variant::from(chosen.next().unwrap_or_default()));
        details.insert("system_volume", Variant::from(chosen.next().unwrap_or_default()));
    }
    details
}

fn pressed(answer: &Answer) -> HashMap<&'static str, Variant<'static>> {
    let Answer::Button(number) = answer else {
        return HashMap::new();
    };
    HashMap::from([("choice", Variant::from(i32::try_from(*number).unwrap_or_default()))])
}

#[expect(clippy::too_many_arguments, reason = "The interface of GTK defines the arguments")]
#[interface(name = "org.Gtk.MountOperationHandler")]
impl Handler {
    async fn ask_password(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
        id: String,
        message: String,
        _icon_name: String,
        _default_user: String,
        _default_domain: String,
        flags: u32,
    ) -> fdo::Result<Response> {
        let question = |is_again, program| {
            Question::Fields(password_question(&message, flags, is_again, program))
        };
        let read = |answer| password_details(flags, answer);
        Ok(self.ask((bus, &header), &format!("password {id}"), question, read).await)
    }

    async fn ask_question(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
        id: String,
        message: String,
        _icon_name: String,
        choices: Vec<String>,
    ) -> fdo::Result<Response> {
        let (heading, text) = divide(&message);
        let question = |_, program: Option<Program>| {
            let programs = program.into_iter().collect();
            let buttons = Buttons { heading, text, names: choices, programs, is_dangerous: false };
            Question::Buttons(buttons)
        };
        Ok(self.ask((bus, &header), &format!("question {id}"), question, |it| pressed(&it)).await)
    }

    async fn show_processes(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
        id: String,
        message: String,
        _icon_name: String,
        application_pids: Vec<i32>,
        choices: Vec<String>,
    ) -> fdo::Result<Response> {
        let (heading, text) = divide(&message);
        let mut programs: Vec<Program> = Vec::new();
        for id in application_pids {
            let program = u32::try_from(id).ok().and_then(Program::of);
            programs.extend(program.filter(|program| !programs.contains(program)));
        }
        // The first choice removes the drive while programs still write to it.
        let buttons = Buttons { heading, text, names: choices, programs, is_dangerous: true };
        let question = |_, _| Question::Buttons(buttons);
        Ok(self.ask((bus, &header), &format!("processes {id}"), question, |it| pressed(&it)).await)
    }

    #[expect(clippy::needless_pass_by_value, reason = "`zbus` passes the value")]
    fn close(&self, #[zbus(header)] header: Header<'_>) {
        if let Some(app) = header.sender() {
            self.end(app.as_str());
        }
    }
}

#[cfg(test)]
mod tests {
    use futures::channel::mpsc::unbounded;

    use super::*;
    use crate::agent::Event;
    use crate::wire::Secret;

    fn answer(texts: &[&str], chosen: &[bool]) -> Answer {
        let texts = texts.iter().map(|text| Secret((*text).into())).collect();
        Answer::Fields { texts, chosen: chosen.to_vec() }
    }

    #[test]
    fn a_dialog_closes_with_its_app() {
        let (events, mut received) = unbounded();
        let handler = Handler::new(Talks::new(events));
        // The call of the app still waits, so its talk stays.
        let _waiting = handler.talk("app", "one").0;
        handler.end("other");
        assert!(received.try_recv().is_err());
        handler.end("app");
        assert!(matches!(received.try_recv(), Ok(Event::HangUp(0))));
    }

    #[test]
    fn a_drive_needs_one_password() {
        let question = password_question("Unlock\nThe drive “A”\n", 1 | CAN_SAVE, false, None);
        assert_eq!(
            (question.heading.as_str(), question.text.as_str()),
            ("Unlock", "The drive “A”")
        );
        assert_eq!((question.items.len(), question.warning.as_str()), (1, ""));
        assert_eq!(question.choices, ["Remember this password"]);
        let details = password_details(1 | CAN_SAVE, answer(&["one"], &[true]));
        assert_eq!(details["password"], Variant::from("one"));
        assert_eq!(details["password_save"], Variant::from(SAVE_ALWAYS));
        assert_eq!(details.len(), 2);
        // Without the box, the answer cannot contain it.
        assert_eq!(password_question("Unlock", 1, false, None).choices, Vec::<String>::new());
        let details = password_details(1, answer(&["one"], &[]));
        assert_eq!(details["password_save"], Variant::from(SAVE_NEVER));
        assert_eq!(password_question("Unlock", 1, true, None).warning, "Wrong password");
    }

    #[test]
    fn a_drive_of_truecrypt_has_more_settings() {
        let flags = 1 | CAN_SAVE | IS_TRUECRYPT;
        let question = password_question("Unlock", flags, false, None);
        assert_eq!((question.items.len(), question.choices.len()), (2, 3));
        let details = password_details(flags, answer(&["one", " 485 "], &[false, true, false]));
        assert_eq!(details["pim"], Variant::from(485_u32));
        assert_eq!(details["hidden_volume"], Variant::from(true));
        assert_eq!(details["system_volume"], Variant::from(false));
        let details = password_details(flags, answer(&["one", ""], &[false, false, false]));
        assert_eq!(details["pim"], Variant::from(0_u32));
    }

    #[test]
    fn the_end_of_a_question_does_not_end_another_one() {
        let (events, _received) = unbounded();
        let handler = Handler::new(Talks::new(events));
        let names =
            || handler.change(|all| all.iter().map(|it| it.name.clone()).collect::<Vec<_>>());
        for name in ["a", "b", "c"] {
            assert!(!handler.talk(":1.1", name).1);
        }
        handler.talk(":1.2", "d");
        handler.change(|all| all.get_mut(1).unwrap().is_answered = true);
        handler.end(":1.1");
        assert_eq!(names(), ["a", "c", "d"]);
        assert!(handler.talk(":1.1", "c").1);
        handler.end(":1.1");
        handler.end(":1.3");
        assert_eq!(names(), ["c", "d"]);
    }
}
