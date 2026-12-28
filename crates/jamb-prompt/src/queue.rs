//! The order of the questions. Only one dialog is open, and the others wait.

use std::collections::{HashSet, VecDeque};
use std::mem;

use crate::wire::{Answer, Question};

/// A program of the session bus that wants to ask questions, and the object that receives the answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Client {
    pub name: String,
    pub path: String,
}

/// The source of a question.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Source {
    /// A request of polkit with its number.
    Rights(String),
    Client(Client),
    /// A talk with its number.
    Talk(u64),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Reply {
    /// The client can ask its first question.
    Ready,
    Yes {
        exchange: String,
        chosen: bool,
        strength: i32,
    },
    No,
}

/// The work that follows from an event.
#[derive(Debug, PartialEq, Eq)]
pub enum Work {
    /// Opens a dialog with this number.
    Open(u64, Question),
    /// Shows the next question in the open dialog.
    Show(Question),
    Close,
    /// Answers the request of polkit with this number.
    Finish {
        cookie: String,
        right: bool,
    },
    Reply(Client, Reply),
    /// Answers the last question of a talk. Without an answer, the user has refused.
    Tell(u64, Option<Answer>),
    /// The user has closed the dialog of a talk during the check of an answer.
    Leave(u64),
    /// The questions of a client have ended.
    End(Client),
}

#[derive(Debug)]
struct Prompter {
    client: Client,
    turn: Turn,
    /// The user has closed the dialog while the client checked the password. This answers its next question.
    canceled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Turn {
    /// Another client is first. A keyring that is open after the first question needs no second one.
    Later,
    Now,
    /// The user has refused. Some clients never end their questions after that, so the next one follows already.
    Over,
}

#[derive(Debug)]
struct Open {
    number: u64,
    source: Source,
    /// The dialog waits for the answer of the user.
    asks: bool,
}

#[derive(Debug, Default)]
pub struct Queue {
    clients: Vec<Prompter>,
    waiting: VecDeque<(Source, Question)>,
    /// The talks whose dialog the user has closed during the check of an answer. This answers their next question.
    closed: HashSet<u64>,
    open: Option<Open>,
    /// The number of dialogs since the start.
    dialogs: u64,
    work: Vec<Work>,
}

impl Queue {
    /// Returns the work since the last call, in its order.
    pub fn work(&mut self) -> Vec<Work> {
        mem::take(&mut self.work)
    }

    /// Adds a request of polkit.
    pub fn ask(&mut self, cookie: String, question: Question) {
        self.waiting.push_back((Source::Rights(cookie), question));
        self.open_next();
    }

    /// Removes a request that polkit does not need any more.
    pub fn withdraw(&mut self, cookie: &str) {
        self.remove(&Source::Rights(cookie.to_owned()));
        self.open_next();
    }

    /// Removes all requests of polkit, because its service has ended.
    pub fn withdraw_all(&mut self) {
        self.waiting.retain(|(source, _)| !matches!(source, Source::Rights(_)));
        if self.open.as_ref().is_some_and(|open| matches!(open.source, Source::Rights(_))) {
            self.close();
        }
        self.open_next();
    }

    /// Adds a question of a talk. It takes the place of the last one, also if that one still waits for its answer.
    pub fn say(&mut self, talk: u64, question: Question) {
        let source = Source::Talk(talk);
        if self.closed.remove(&talk) {
            self.work.push(Work::Tell(talk, None));
        } else if let Some(open) = self.open.as_mut().filter(|open| open.source == source) {
            open.asks = true;
            self.work.push(Work::Show(question));
        } else if let Some((_, last)) = self.waiting.iter_mut().find(|(it, _)| *it == source) {
            *last = question;
        } else {
            self.waiting.push_back((source, question));
            self.open_next();
        }
    }

    /// Returns true if the user has closed the dialog of a talk during the check of an answer.
    pub fn is_closed(&self, talk: u64) -> bool {
        self.closed.contains(&talk)
    }

    /// Ends a talk.
    pub fn hang_up(&mut self, talk: u64) {
        self.closed.remove(&talk);
        self.remove(&Source::Talk(talk));
        self.open_next();
    }

    pub fn begin(&mut self, client: Client) -> Result<(), &'static str> {
        if self.clients.iter().any(|prompter| prompter.client == client) {
            return Err("The questions have already begun");
        }
        self.clients.push(Prompter { client, turn: Turn::Later, canceled: false });
        self.start_next();
        Ok(())
    }

    /// Adds the question of a client, or shows it in the dialog with its last one.
    pub fn perform(&mut self, client: &Client, question: Question) -> Result<(), &'static str> {
        let source = Source::Client(client.clone());
        let asks = |open: &Open| open.source == source && open.asks;
        if self.open.as_ref().is_some_and(asks) || self.waiting.iter().any(|(it, _)| *it == source)
        {
            return Err("The last question still waits for its answer");
        }
        let prompter = self.clients.iter_mut().find(|prompter| prompter.client == *client);
        let prompter = prompter.ok_or("The questions have not begun")?;
        if mem::take(&mut prompter.canceled) {
            self.refuse(client);
            return Ok(());
        }
        if let Some(open) = self.open.as_mut().filter(|open| open.source == source) {
            open.asks = true;
            self.work.push(Work::Show(question));
        } else {
            self.waiting.push_back((source, question));
            self.open_next();
        }
        Ok(())
    }

    /// Ends the questions of a client.
    pub fn stop(&mut self, client: &Client) {
        if self.clients.iter().any(|prompter| prompter.client == *client) {
            self.forget(client);
            self.work.push(Work::End(client.clone()));
            self.start_next();
            self.open_next();
        }
    }

    /// Forgets the questions of a program that has left the bus.
    pub fn leave(&mut self, name: &str) {
        let clients = self.clients.iter().map(|prompter| &prompter.client);
        let gone: Vec<Client> = clients.filter(|client| client.name == name).cloned().collect();
        for client in gone {
            self.forget(&client);
        }
        self.start_next();
        self.open_next();
    }

    pub fn answer(&mut self, number: u64, answer: Answer) {
        let Some(open) = self.open.as_mut().filter(|open| open.number == number && open.asks)
        else {
            return;
        };
        let work = match (&open.source, answer) {
            (Source::Rights(cookie), Answer::Right) => {
                Work::Finish { cookie: cookie.clone(), right: true }
            }
            (Source::Client(client), Answer::Yes { exchange, chosen, strength }) => {
                Work::Reply(client.clone(), Reply::Yes { exchange, chosen, strength })
            }
            (Source::Talk(talk), answer @ (Answer::Fields { .. } | Answer::Button(_))) => {
                Work::Tell(*talk, Some(answer))
            }
            _ => return,
        };
        open.asks = false;
        self.work.push(work);
    }

    /// Follows the end of a dialog. Without an answer, the user has refused.
    pub fn end(&mut self, number: u64) {
        let Some(open) = self.open.take_if(|open| open.number == number) else {
            return;
        };
        match (open.source, open.asks) {
            (Source::Rights(cookie), true) => self.work.push(Work::Finish { cookie, right: false }),
            (Source::Rights(_), false) => {}
            (Source::Talk(talk), true) => self.work.push(Work::Tell(talk, None)),
            (Source::Talk(talk), false) => {
                self.closed.insert(talk);
                self.work.push(Work::Leave(talk));
            }
            (Source::Client(client), true) => self.refuse(&client),
            (Source::Client(client), false) => {
                let mut clients = self.clients.iter_mut();
                if let Some(prompter) = clients.find(|prompter| prompter.client == client) {
                    prompter.canceled = true;
                }
            }
        }
        self.open_next();
    }

    fn refuse(&mut self, client: &Client) {
        self.work.push(Work::Reply(client.clone(), Reply::No));
        if let Some(prompter) = self.clients.iter_mut().find(|prompter| prompter.client == *client)
        {
            prompter.turn = Turn::Over;
        }
        self.start_next();
    }

    fn forget(&mut self, client: &Client) {
        self.clients.retain(|prompter| prompter.client != *client);
        self.remove(&Source::Client(client.clone()));
    }

    fn remove(&mut self, source: &Source) {
        self.waiting.retain(|(other, _)| other != source);
        if self.open.as_ref().is_some_and(|open| open.source == *source) {
            self.close();
        }
    }

    fn close(&mut self) {
        self.open = None;
        self.work.push(Work::Close);
    }

    fn start_next(&mut self) {
        if self.clients.iter().any(|prompter| prompter.turn == Turn::Now) {
            return;
        }
        if let Some(next) = self.clients.iter_mut().find(|prompter| prompter.turn == Turn::Later) {
            next.turn = Turn::Now;
            self.work.push(Work::Reply(next.client.clone(), Reply::Ready));
        }
    }

    fn open_next(&mut self) {
        if self.open.is_none()
            && let Some((source, question)) = self.waiting.pop_front()
        {
            self.dialogs += 1;
            self.open = Some(Open { number: self.dialogs, source, asks: true });
            self.work.push(Work::Open(self.dialogs, question));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::Rights;

    fn question(message: &str) -> Question {
        Question::Rights(Rights {
            message: message.into(),
            program: None,
            user: "brett".into(),
            is_other: false,
            cookie: String::new(),
        })
    }

    fn client(path: &str) -> Client {
        Client { name: format!(":1.{path}"), path: format!("/{path}") }
    }

    fn yes() -> Answer {
        Answer::Yes { exchange: "secret".into(), chosen: false, strength: 0 }
    }

    fn replied(path: &str, reply: Reply) -> Work {
        Work::Reply(client(path), reply)
    }

    fn finished(cookie: &str, right: bool) -> Work {
        Work::Finish { cookie: cookie.into(), right }
    }

    #[test]
    fn only_one_dialog_is_open() {
        let mut queue = Queue::default();
        queue.ask("a".into(), question("one"));
        queue.ask("b".into(), question("two"));
        assert_eq!(queue.work(), [Work::Open(1, question("one"))]);
        queue.answer(1, Answer::Right);
        assert_eq!(queue.work(), [finished("a", true)]);
        queue.end(1);
        assert_eq!(queue.work(), [Work::Open(2, question("two"))]);
        // The first dialog can say nothing more.
        queue.answer(1, Answer::Right);
        queue.end(1);
        assert_eq!(queue.work(), []);
        queue.end(2);
        assert_eq!(queue.work(), [finished("b", false)]);
    }

    #[test]
    fn a_request_can_end_before_its_answer() {
        let mut queue = Queue::default();
        for cookie in ["a", "b", "c", "d"] {
            queue.ask(cookie.into(), question(cookie));
        }
        queue.work();
        queue.withdraw("b");
        assert_eq!(queue.work(), []);
        queue.withdraw("a");
        assert_eq!(queue.work(), [Work::Close, Work::Open(2, question("c"))]);
        queue.end(1);
        assert_eq!(queue.work(), []);
        queue.withdraw_all();
        assert_eq!(queue.work(), [Work::Close]);
    }

    #[test]
    fn a_keyring_checks_the_password_with_its_dialog_open() {
        let (mut queue, one) = (Queue::default(), client("a"));
        queue.begin(one.clone()).unwrap();
        assert!(queue.begin(one.clone()).is_err());
        assert_eq!(queue.work(), [replied("a", Reply::Ready)]);
        queue.perform(&one, question("one")).unwrap();
        assert!(queue.perform(&one, question("one")).is_err());
        assert_eq!(queue.work(), [Work::Open(1, question("one"))]);
        queue.answer(1, yes());
        let reply = Reply::Yes { exchange: "secret".into(), chosen: false, strength: 0 };
        assert_eq!(queue.work(), [replied("a", reply)]);
        // The password was wrong.
        queue.perform(&one, question("two")).unwrap();
        assert_eq!(queue.work(), [Work::Show(question("two"))]);
        queue.answer(1, yes());
        queue.work();
        queue.stop(&one);
        assert_eq!(queue.work(), [Work::Close, Work::End(one.clone())]);
        assert!(queue.perform(&one, question("one")).is_err());
    }

    #[test]
    fn a_refused_keyring_does_not_stop_the_next_one() {
        let (mut queue, one, two) = (Queue::default(), client("a"), client("b"));
        queue.begin(one.clone()).unwrap();
        queue.begin(two.clone()).unwrap();
        queue.perform(&one, question("one")).unwrap();
        queue.work();
        queue.end(1);
        assert_eq!(queue.work(), [replied("a", Reply::No), replied("b", Reply::Ready)]);
        // It can still ask, for example whether it can delete the key.
        queue.perform(&one, question("again")).unwrap();
        assert_eq!(queue.work(), [Work::Open(2, question("again"))]);
        queue.stop(&one);
        assert_eq!(queue.work(), [Work::Close, Work::End(one)]);
    }

    #[test]
    fn a_dialog_that_closes_during_the_check_refuses_the_next_question() {
        let (mut queue, one) = (Queue::default(), client("a"));
        queue.begin(one.clone()).unwrap();
        queue.perform(&one, question("one")).unwrap();
        queue.answer(1, yes());
        queue.work();
        queue.end(1);
        assert_eq!(queue.work(), []);
        queue.perform(&one, question("two")).unwrap();
        assert_eq!(queue.work(), [replied("a", Reply::No)]);
        queue.perform(&one, question("three")).unwrap();
        assert_eq!(queue.work(), [Work::Open(2, question("three"))]);
    }

    #[test]
    fn a_talk_asks_until_the_answer_is_right() {
        let mut queue = Queue::default();
        let answer = || Answer::Fields { texts: Vec::new(), chosen: vec![true] };
        queue.say(1, question("one"));
        queue.say(2, question("two"));
        assert_eq!(queue.work(), [Work::Open(1, question("one"))]);
        // The answer of another kind of dialog does not count.
        queue.answer(1, Answer::Right);
        assert_eq!(queue.work(), []);
        queue.answer(1, answer());
        assert_eq!(queue.work(), [Work::Tell(1, Some(answer()))]);
        queue.say(1, question("wrong"));
        assert_eq!(queue.work(), [Work::Show(question("wrong"))]);
        // A new question can take the place of an open one or of one that waits.
        queue.say(1, question("changed"));
        queue.say(2, question("changed"));
        assert_eq!(queue.work(), [Work::Show(question("changed"))]);
        queue.answer(1, answer());
        queue.hang_up(1);
        let work = [Work::Tell(1, Some(answer())), Work::Close, Work::Open(2, question("changed"))];
        assert_eq!(queue.work(), work);
        queue.end(2);
        assert_eq!(queue.work(), [Work::Tell(2, None)]);
    }

    #[test]
    fn a_dialog_that_closes_during_the_check_ends_the_talk() {
        let mut queue = Queue::default();
        queue.say(1, question("one"));
        queue.answer(1, Answer::Button(0));
        queue.work();
        assert!(!queue.is_closed(1));
        queue.end(1);
        assert_eq!(queue.work(), [Work::Leave(1)]);
        assert!(queue.is_closed(1));
        queue.say(1, question("two"));
        assert_eq!(queue.work(), [Work::Tell(1, None)]);
        queue.say(1, question("three"));
        assert_eq!(queue.work(), [Work::Open(2, question("three"))]);
        queue.hang_up(1);
        queue.hang_up(1);
        assert_eq!(queue.work(), [Work::Close]);
    }

    #[test]
    fn a_program_that_ends_makes_room() {
        let (mut queue, one, two) = (Queue::default(), client("a"), client("b"));
        queue.begin(one.clone()).unwrap();
        queue.begin(two.clone()).unwrap();
        queue.perform(&one, question("one")).unwrap();
        queue.ask("c".into(), question("rights"));
        queue.work();
        queue.leave(&one.name);
        let next = Work::Open(2, question("rights"));
        assert_eq!(queue.work(), [Work::Close, replied("b", Reply::Ready), next]);
        queue.leave(":1.99");
        assert_eq!(queue.work(), []);
    }
}
