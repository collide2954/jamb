//! The dialog. It is a process of its own that ends with its question, so a password stays in memory only for a short time.

use std::io::{self, Write};
use std::thread;
use std::time::Instant;

use anyhow::{Context, Result};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use iced::advanced::widget::Id;
use iced::advanced::widget::operation::focusable::find_focused;
use iced::keyboard::{self, Key, key::Named};
use iced::widget::operation;
use iced::window::settings::PlatformSpecific;
use iced::{Element, Event, Size, Subscription, Task, Theme, event, mouse, theme, window};
use jamb_apps::Languages;
use jamb_control::{PROMPT, State};
use jamb_look::{Colors, colors};
use jamb_widgets::paint;

use crate::check::{Check, Helper, Said, Step};
use crate::view;
use crate::wire::{Answer, Kind, Question, Secret};

/// The names of the fields for the focus. A question has at most as many fields.
pub const FIELDS: [&str; 6] = ["field-0", "field-1", "field-2", "field-3", "field-4", "field-5"];

const WRONG: &str = "Wrong password";
const FAILED: &str = "The password could not be checked";

/// A control that the keys can reach. Each kind has its numbers from the top and from the left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Field(usize),
    Choice(usize),
    Button(usize),
}

/// The content of the dialog.
#[expect(clippy::struct_excessive_bools, reason = "The values do not depend on each other")]
#[derive(Debug)]
pub struct Form {
    pub question: Question,
    /// The names of the programs, each with that of its process if it is another one.
    pub programs: Vec<(String, Option<String>)>,
    pub texts: Vec<String>,
    pub is_shown: bool,
    pub chosen: Vec<bool>,
    pub focus: Control,
    /// The keys have moved the focus to a control that is no field.
    pub shows_ring: bool,
    /// The start of the present check.
    pub check: Option<Instant>,
    /// The reason why the dialog is still open.
    pub refusal: Option<String>,
    /// The user has seen that an empty password protects nothing.
    is_warned: bool,
    /// The question and the messages of PAM.
    pub pam: Check,
    pub caps_lock: bool,
}

/// The work after a click on the main button.
#[derive(Debug, PartialEq, Eq)]
pub enum Submit {
    /// The form has a mistake, which it shows.
    Nothing,
    /// The answer to the question of polkit.
    Password(String),
    /// The answer to the question of the keyring.
    Keyring(String),
    /// The answer to a question of the program that always runs.
    Answer(Answer),
}

impl Form {
    pub fn new(question: Question) -> Self {
        let mut form = Self {
            programs: Vec::new(),
            texts: Vec::new(),
            is_shown: false,
            chosen: Vec::new(),
            focus: Control::Button(0),
            shows_ring: false,
            check: None,
            refusal: None,
            is_warned: false,
            pam: Check::default(),
            caps_lock: false,
            question,
        };
        form.start();
        form
    }

    /// Shows the next question of the same program.
    fn follow(&mut self, question: Question) {
        let keeps = matches!((&self.question, &question), (Question::Buttons(last), Question::Buttons(next)) if last.names == next.names);
        self.question = question;
        if keeps {
            // Only the list of the programs has changed. The user can be on the way to a button.
            self.check = None;
        } else {
            self.start();
        }
    }

    fn start(&mut self) {
        self.check = None;
        self.is_warned = false;
        self.chosen = vec![false; self.choices().len()];
        self.texts = vec![String::new(); self.field_count()];
        match &self.question {
            Question::Keyring(question) => {
                self.chosen = question.choice.iter().map(|(_, chosen)| *chosen).collect();
                self.refusal = Some(question.warning.clone());
            }
            Question::Fields(question) => {
                let values = question.items.iter().map(|field| field.value.0.clone());
                self.texts = values.take(FIELDS.len()).collect();
                self.refusal = Some(question.warning.clone());
            }
            Question::Rights(_) | Question::Buttons(_) => {}
        }
        self.refusal = self.refusal.take().filter(|refusal| !refusal.is_empty());
        self.focus_first();
    }

    /// Moves the focus to the first empty field. Without a field, it goes to the button that changes nothing, because the
    /// user can press a key for the window below an unexpected question.
    fn focus_first(&mut self) {
        let empty = self.texts.iter().position(String::is_empty);
        let is_field = !self.texts.is_empty();
        self.focus = if is_field { Control::Field(empty.unwrap_or(0)) } else { Control::Button(0) };
        self.shows_ring = false;
    }

    fn field_count(&self) -> usize {
        match &self.question {
            Question::Rights(_) => 1,
            Question::Keyring(question) => match question.kind {
                Kind::Confirm => 0,
                Kind::Password => 1,
                Kind::New => 2,
            },
            Question::Fields(question) => question.items.len().min(FIELDS.len()),
            Question::Buttons(_) => 0,
        }
    }

    /// The user chooses a new password for a keyring.
    fn is_new(&self) -> bool {
        matches!(&self.question, Question::Keyring(question) if question.kind == Kind::New)
    }

    /// Returns the labels of the boxes.
    pub fn choices(&self) -> Vec<&str> {
        match &self.question {
            Question::Keyring(question) => {
                question.choice.iter().map(|(label, _)| label.as_str()).collect()
            }
            Question::Fields(question) => question.choices.iter().map(String::as_str).collect(),
            Question::Rights(_) | Question::Buttons(_) => Vec::new(),
        }
    }

    /// Returns the names of the buttons from the left. The last one is the main button.
    pub fn buttons(&self) -> Vec<&str> {
        match &self.question {
            Question::Rights(_) => vec!["Cancel", "Continue"],
            Question::Keyring(question) => {
                let buttons = [question.cancel.as_str(), &question.accept];
                buttons.into_iter().filter(|name| !name.is_empty()).collect()
            }
            Question::Fields(question) => vec!["Cancel", &question.accept],
            Question::Buttons(question) => {
                question.names.iter().rev().map(String::as_str).collect()
            }
        }
    }

    /// Returns the controls in their order for the keys.
    fn controls(&self) -> Vec<Control> {
        let fields = (0..self.texts.len()).map(Control::Field);
        let choices = (0..self.chosen.len()).map(Control::Choice);
        fields.chain(choices).chain((0..self.buttons().len()).map(Control::Button)).collect()
    }

    fn step(&mut self, by: isize) {
        let controls = self.controls();
        let index = controls.iter().position(|control| *control == self.focus).unwrap_or(0);
        let next = index.cast_signed() + by;
        let count = controls.len().max(1).cast_signed();
        if let Some(control) = controls.get(next.rem_euclid(count).unsigned_abs()) {
            self.focus = *control;
            self.shows_ring = true;
        }
    }

    /// Returns true if the answer can leave a field empty. A new password can be empty after a warning.
    fn is_optional(&self, field: usize) -> bool {
        match &self.question {
            Question::Fields(question) => {
                question.items.get(field).is_some_and(|field| field.is_optional)
            }
            _ => self.is_new(),
        }
    }

    /// Returns the first field that is still empty.
    fn missing(&self) -> Option<usize> {
        (0..self.texts.len()).find(|field| {
            self.texts.get(*field).is_some_and(String::is_empty) && !self.is_optional(*field)
        })
    }

    /// The main button does something.
    pub fn can_submit(&self) -> bool {
        self.check.is_none() && self.missing().is_none()
    }

    /// The text below the fields.
    pub fn hint(&self) -> Option<&str> {
        let refusal = self.refusal.as_deref();
        if self.caps_lock && refusal.is_none_or(|refusal| refusal == WRONG) {
            return Some("Caps Lock is on");
        }
        refusal.or_else(|| self.pam.message())
    }

    pub fn placeholder(&self, field: usize) -> String {
        let rights = match &self.question {
            Question::Rights(rights) => rights,
            Question::Fields(question) => {
                let label = question.items.get(field).map(|field| field.label.clone());
                return label.unwrap_or_default();
            }
            _ if !self.is_new() => return "Password".into(),
            _ => return ["New password", "The same password again"][field.min(1)].into(),
        };
        match self.pam.question() {
            // PAM can want something else, such as the code of another device.
            Some((text, _)) if !is_usual(text) => text.trim_end_matches(':').to_owned(),
            _ if rights.is_other => format!("Password of {}", rights.user),
            _ => "Password".into(),
        }
    }

    /// The field hides its text.
    pub fn is_secret(&self, field: usize) -> bool {
        match &self.question {
            Question::Fields(question) => {
                question.items.get(field).is_none_or(|field| field.is_secret)
            }
            _ => self.pam.question().is_none_or(|(_, is_secret)| is_secret),
        }
    }

    /// Follows a click on a button. Without a result, the dialog ends.
    pub fn press(&mut self, button: usize) -> Option<Submit> {
        let last = self.buttons().len().saturating_sub(1);
        if matches!(self.question, Question::Buttons(_)) {
            if self.check.is_some() {
                return Some(Submit::Nothing);
            }
            self.check = Some(Instant::now());
            return Some(Submit::Answer(Answer::Button(last.saturating_sub(button))));
        }
        (button == last).then(|| self.submit())
    }

    pub fn submit(&mut self) -> Submit {
        if self.check.is_some() {
            return Submit::Nothing;
        }
        if let Some(field) = self.missing() {
            self.focus = Control::Field(field);
            return Submit::Nothing;
        }
        if let (true, [first, second]) = (self.is_new(), self.texts.as_mut_slice()) {
            if first != second {
                self.focus = Control::Field(1);
                // The first Enter only leads to the second field.
                if !second.is_empty() {
                    self.refusal = Some("The passwords are different".into());
                }
                second.clear();
                return Submit::Nothing;
            }
            if first.is_empty() && !self.is_warned {
                self.is_warned = true;
                self.refusal =
                    Some("An empty password protects nothing. Continue again to use it.".into());
                return Submit::Nothing;
            }
        }
        self.refusal = None;
        self.is_warned = false;
        self.check = Some(Instant::now());
        // The fields keep their dots until the end of the check.
        let texts = self.texts.clone();
        if matches!(self.question, Question::Fields(_)) {
            let texts = texts.into_iter().map(Secret).collect();
            return Submit::Answer(Answer::Fields { texts, chosen: self.chosen.clone() });
        }
        let password = texts.into_iter().next().unwrap_or_default();
        match self.question {
            Question::Rights(_) => Submit::Password(password),
            _ => Submit::Keyring(password),
        }
    }

    /// Follows a change of a field. During a check, the text would be lost.
    fn write(&mut self, field: usize, text: String) {
        if self.check.is_some() {
            return;
        }
        if let Some(present) = self.texts.get_mut(field) {
            *present = text;
        }
        self.focus = Control::Field(field);
        self.shows_ring = false;
        self.refusal = None;
    }

    fn choose(&mut self, choice: usize) {
        if self.check.is_none()
            && let Some(chosen) = self.chosen.get_mut(choice)
        {
            *chosen = !*chosen;
        }
    }

    fn refuse(&mut self, reason: String) {
        self.refusal = Some(reason);
        self.ask_again();
    }

    /// Removes the passwords after a check.
    fn ask_again(&mut self) {
        self.check = None;
        for field in 0..self.texts.len() {
            if self.is_secret(field) {
                self.texts[field].clear();
            }
        }
        self.focus_first();
    }

    /// Follows a message of PAM, which can have another question in the same check.
    fn hear(&mut self, said: Said) -> Step {
        let step = self.pam.hear(said);
        if step == Step::Wait && self.check.is_some() && self.pam.question().is_some() {
            self.ask_again();
        }
        step
    }
}

/// Returns a number between 0 and 10 for a password. Programs only compare it with 0, which means an empty password.
fn strength(password: &str) -> i32 {
    i32::try_from(password.chars().take(10).count()).unwrap_or_default()
}

/// Returns true for the question of PAM for a normal password.
fn is_usual(text: &str) -> bool {
    text.trim_end_matches(':').eq_ignore_ascii_case("password")
}

#[derive(Clone, Debug)]
pub enum Message {
    State(State),
    /// The compositor has ended or closed the window, or no program needs the answer any more.
    End,
    Question(Question),
    /// The check with this number has a message.
    Said(u64, Said),
    Write(usize, String),
    Show,
    Choose(usize),
    /// The user has pressed or released a button of the mouse.
    Pointed,
    /// The field with the focus after that. A click beside all fields removes it.
    Focused(Option<usize>),
    Step(isize),
    /// Space outside a field.
    Press,
    /// Enter outside a field. It continues, also from a box.
    Enter,
    Cancel,
    /// A click on a button.
    Click(usize),
    Submit,
    Frame(Instant),
}

struct Dialog {
    state: State,
    form: Form,
    helper: Option<Helper>,
    /// The number of checks since the start.
    checks: u64,
    messages: UnboundedSender<Message>,
    frame: Instant,
}

pub fn run() -> Result<()> {
    let mut question = String::new();
    io::stdin().read_line(&mut question).context("The question is missing")?;
    let form = Form::new(serde_json::from_str(&question).context("The question is unknown")?);
    let (_, mut states) = jamb_control::connect().context("Could not connect to the compositor")?;
    // The window has the right colors from the start.
    let state = states.next().context("The compositor sent no state")??;
    let states = jamb_widgets::listen(states, |state| state.map_or(Message::End, Message::State));
    let (messages, received) = unbounded();
    let sender = messages.clone();
    thread::spawn(move || {
        for line in io::stdin().lines().map_while(Result::ok) {
            match serde_json::from_str(&line) {
                Ok(question) => _ = sender.unbounded_send(Message::Question(question)),
                Err(error) => eprintln!("The question is unknown: {error}"),
            }
        }
        let _ = sender.unbounded_send(Message::End);
    });
    let mut dialog =
        Dialog { state, form, helper: None, checks: 0, messages, frame: Instant::now() };
    dialog.start();
    let size = dialog.size();
    let parts = jamb_widgets::once((dialog, states, received));
    let boot = move || {
        let (dialog, states, received): (_, _, UnboundedReceiver<Message>) = parts();
        let streams = [Task::stream(states), Task::stream(received)];
        let focus = Dialog::focus(&dialog);
        (dialog, Task::batch(streams.into_iter().chain([focus])))
    };
    let program = iced::application(boot, Dialog::update, Dialog::view)
        .settings(jamb_widgets::settings_with_icons(PROMPT))
        .window(window::Settings {
            size,
            decorations: false,
            platform_specific: PlatformSpecific {
                application_id: PROMPT.into(),
                ..PlatformSpecific::default()
            },
            ..window::Settings::default()
        })
        .title("Password")
        .style(Dialog::style)
        .subscription(Dialog::subscription);
    jamb_widgets::end(program.run())?;
    Ok(())
}

impl Dialog {
    /// Reads the name of the program, and starts the first check.
    fn start(&mut self) {
        self.read_programs();
        self.form.caps_lock = self.state.caps_lock;
        self.start_check();
    }

    fn read_programs(&mut self) {
        let programs = match &self.form.question {
            Question::Rights(rights) => rights.program.as_slice(),
            Question::Keyring(question) => question.program.as_slice(),
            Question::Fields(question) => question.program.as_slice(),
            Question::Buttons(question) => &question.programs,
        };
        if programs.is_empty() {
            self.form.programs.clear();
            return;
        }
        let apps = jamb_apps::load(&Languages::of_user());
        let mut names: Vec<(String, Option<String>)> = Vec::new();
        for name in programs.iter().map(|program| program.names(&apps)) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        self.form.programs = names;
    }

    fn colors(&self) -> Colors {
        colors(self.state.scheme)
    }

    fn style(&self, _theme: &Theme) -> theme::Style {
        let colors = self.colors();
        theme::Style { background_color: paint(colors.surface), text_color: paint(colors.text) }
    }

    fn size(&self) -> Size {
        view::size(&self.form)
    }

    fn view(&self) -> Element<'_, Message> {
        let passed = self.form.check.map(|start| self.frame.saturating_duration_since(start));
        view::dialog(&self.form, passed, self.colors())
    }

    fn subscription(&self) -> Subscription<Message> {
        let frames = if self.form.check.is_some() {
            window::frames().map(Message::Frame)
        } else {
            Subscription::none()
        };
        Subscription::batch([event::listen_with(listen), frames])
    }

    /// Moves the focus of iced to the field, or away from all fields.
    fn focus(&self) -> Task<Message> {
        let field = match self.form.focus {
            Control::Field(field) => FIELDS.get(field).copied(),
            Control::Choice(_) | Control::Button(_) => None,
        };
        operation::focus(field.unwrap_or_default())
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        let size = self.size();
        let task = self.handle(message);
        let new = self.size();
        if new == size {
            return task;
        }
        let resize = window::latest().and_then(move |id| window::resize(id, new));
        Task::batch([task, resize])
    }

    fn handle(&mut self, message: Message) -> Task<Message> {
        let form = &mut self.form;
        match message {
            Message::State(state) => {
                form.caps_lock = state.caps_lock;
                self.state = state;
            }
            Message::End | Message::Cancel => return iced::exit(),
            Message::Question(question) => {
                form.follow(question);
                self.read_programs();
                return self.focus();
            }
            Message::Said(number, said) => {
                if number == self.checks {
                    let step = form.hear(said);
                    return Task::batch([self.act(step), self.focus()]);
                }
            }
            Message::Write(field, text) => form.write(field, text),
            Message::Show => {
                form.is_shown = !form.is_shown;
                return self.focus();
            }
            Message::Choose(choice) => {
                form.choose(choice);
                return self.focus();
            }
            Message::Pointed => {
                let focused = iced::advanced::widget::operate(find_focused()).collect();
                return focused.map(|ids: Vec<Id>| {
                    let field = |id: &Id| FIELDS.iter().position(|name| Id::new(name) == *id);
                    Message::Focused(ids.first().and_then(field))
                });
            }
            Message::Focused(Some(field)) => {
                form.focus = Control::Field(field);
                form.shows_ring = false;
            }
            Message::Focused(None) => return self.focus(),
            Message::Step(by) => {
                form.step(by);
                return self.focus();
            }
            Message::Press => match form.focus {
                Control::Choice(choice) => form.choose(choice),
                Control::Button(button) => return self.press(button),
                Control::Field(_) => return self.submit(),
            },
            Message::Enter => match form.focus {
                Control::Button(button) => return self.press(button),
                Control::Field(_) | Control::Choice(_) => return self.submit(),
            },
            Message::Click(button) => return self.press(button),
            Message::Submit => return self.submit(),
            Message::Frame(frame) => self.frame = frame,
        }
        Task::none()
    }

    fn press(&mut self, button: usize) -> Task<Message> {
        match self.form.press(button) {
            Some(submit) => self.run(submit),
            None => iced::exit(),
        }
    }

    fn submit(&mut self) -> Task<Message> {
        let submit = self.form.submit();
        self.run(submit)
    }

    fn run(&mut self, submit: Submit) -> Task<Message> {
        let result = match submit {
            Submit::Nothing => return self.focus(),
            Submit::Password(password) => {
                // The last check can have ended without a question.
                if self.helper.is_none() {
                    self.start_check();
                }
                if self.helper.is_none() {
                    return self.focus();
                }
                let step = self.form.pam.submit(password);
                return Task::batch([self.act(step), self.focus()]);
            }
            Submit::Keyring(password) => self.answer(&password),
            Submit::Answer(answer) => send(&answer),
        };
        if let Err(error) = result {
            eprintln!("{error:#}");
            self.form.refuse("The password could not be sent".into());
        }
        self.frame = Instant::now();
        self.focus()
    }

    /// Sends the encrypted password. The program checks it, and then ends the dialog or has another question.
    fn answer(&self, password: &str) -> Result<()> {
        let Question::Keyring(question) = &self.form.question else {
            return Ok(());
        };
        let exchange = match question.kind {
            Kind::Confirm => question.key.open()?,
            Kind::Password | Kind::New => {
                question.key.seal(&question.exchange, question.zeros, password)?
            }
        };
        let chosen = self.form.chosen.first().is_some_and(|chosen| *chosen);
        send(&Answer::Yes { exchange, chosen, strength: strength(password) })
    }

    fn start_check(&mut self) {
        let Question::Rights(rights) = &self.form.question else {
            return;
        };
        self.checks += 1;
        self.form.pam = Check::default();
        let (number, messages) = (self.checks, self.messages.clone());
        let send = move |said| _ = messages.unbounded_send(Message::Said(number, said));
        match Helper::start(&rights.user, &rights.cookie, send) {
            Ok(helper) => self.helper = Some(helper),
            Err(error) => {
                eprintln!("Could not start the helper of polkit: {error}");
                self.helper = None;
                self.form.refuse(FAILED.into());
            }
        }
    }

    fn act(&mut self, step: Step) -> Task<Message> {
        match step {
            Step::Wait => {}
            Step::Send(password) => {
                self.frame = Instant::now();
                if let Some(helper) = &mut self.helper {
                    helper.answer(&password);
                }
            }
            Step::Right => {
                if let Err(error) = send(&Answer::Right) {
                    eprintln!("{error:#}");
                }
                return iced::exit();
            }
            Step::Wrong(reason) => {
                self.form.refuse(reason.unwrap_or_else(|| WRONG.into()));
                let refusal = self.form.refusal.clone();
                self.start_check();
                self.form.refusal = refusal;
            }
            Step::Failed(reason) => {
                self.helper = None;
                self.form.refuse(reason.unwrap_or_else(|| FAILED.into()));
            }
        }
        Task::none()
    }
}

/// Sends an answer to the program that always runs.
fn send(answer: &Answer) -> Result<()> {
    let line = serde_json::to_string(answer)?;
    let mut output = io::stdout().lock();
    writeln!(output, "{line}")?;
    output.flush().context("The answer did not arrive")
}

/// Reads the keys. A field uses the ones that it accepts.
fn listen(event: Event, status: event::Status, _window: window::Id) -> Option<Message> {
    let is_free = status == event::Status::Ignored;
    match event {
        // The compositor closes the window.
        Event::Window(window::Event::CloseRequested) => Some(Message::Cancel),
        Event::Mouse(mouse::Event::ButtonPressed(_) | mouse::Event::ButtonReleased(_)) => {
            Some(Message::Pointed)
        }
        Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => match key.as_ref() {
            Key::Named(Named::Escape) => Some(Message::Cancel),
            Key::Named(Named::Tab) => Some(Message::Step(if modifiers.shift() { -1 } else { 1 })),
            Key::Named(Named::ArrowDown | Named::ArrowRight) if is_free => Some(Message::Step(1)),
            Key::Named(Named::ArrowUp | Named::ArrowLeft) if is_free => Some(Message::Step(-1)),
            Key::Named(Named::Enter) if is_free => Some(Message::Enter),
            Key::Named(Named::Space) if is_free => Some(Message::Press),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exchange::{Key, Zeros};
    use crate::program::Program;
    use crate::wire::{Buttons, Field, Fields, Keyring, Rights};

    fn rights() -> Form {
        Form::new(Question::Rights(Rights {
            message: "Authentication is required to restart a service.".into(),
            program: None,
            user: "root".into(),
            is_other: true,
            cookie: "1".into(),
        }))
    }

    fn keyring(kind: Kind, choice: Option<(&str, bool)>, warning: &str) -> Form {
        Form::new(Question::Keyring(Box::new(Keyring {
            heading: "Unlock".into(),
            text: String::new(),
            warning: warning.into(),
            kind,
            choice: choice.map(|(label, chosen)| (label.into(), chosen)),
            accept: "Continue".into(),
            cancel: "Cancel".into(),
            program: None,
            key: Key::new().unwrap(),
            exchange: String::new(),
            zeros: Zeros::Kept,
        })))
    }

    fn asks(text: &str, is_secret: bool) -> Said {
        Said::Asks { text: text.into(), is_secret }
    }

    #[test]
    fn the_field_names_an_account_that_is_not_the_own_one() {
        let mut form = rights();
        assert_eq!(form.placeholder(0), "Password of root");
        form.pam.hear(asks("Password:", true));
        assert_eq!(form.placeholder(0), "Password of root");
        form.pam.hear(asks("Code of the phone:", false));
        assert_eq!((form.placeholder(0).as_str(), form.is_secret(0)), ("Code of the phone", false));
        assert_eq!(keyring(Kind::Password, None, "").placeholder(0), "Password");
        assert_eq!(keyring(Kind::New, None, "").placeholder(0), "New password");
    }

    #[test]
    fn an_empty_password_is_no_answer() {
        let mut form = rights();
        assert_eq!(form.submit(), Submit::Nothing);
        form.write(0, "one".into());
        assert_eq!(form.submit(), Submit::Password("one".into()));
        // The check still runs.
        form.write(0, "two".into());
        assert_eq!(form.submit(), Submit::Nothing);
        assert_eq!(form.texts, ["one"]);
        form.refuse(WRONG.into());
        assert_eq!(form.texts, [""]);
    }

    #[test]
    fn a_new_password_needs_two_equal_fields() {
        let mut form = keyring(Kind::New, None, "");
        form.write(0, "one".into());
        assert_eq!(form.submit(), Submit::Nothing);
        assert_eq!((form.focus, form.hint()), (Control::Field(1), None));
        form.write(1, "two".into());
        assert_eq!(form.submit(), Submit::Nothing);
        assert_eq!(
            (form.texts[1].as_str(), form.hint()),
            ("", Some("The passwords are different"))
        );
        form.write(1, "one".into());
        assert_eq!(form.submit(), Submit::Keyring("one".into()));
    }

    #[test]
    fn a_new_password_is_empty_only_after_a_warning() {
        let mut form = keyring(Kind::New, None, "");
        assert_eq!(form.submit(), Submit::Nothing);
        assert!(form.hint().unwrap().starts_with("An empty password"));
        assert_eq!(form.submit(), Submit::Keyring(String::new()));
    }

    #[test]
    fn only_an_empty_password_has_no_strength() {
        assert_eq!([strength(""), strength("é"), strength("correct horse")], [0, 1, 10]);
    }

    #[test]
    fn a_question_without_a_password_starts_on_the_button_that_changes_nothing() {
        let mut form = keyring(Kind::Confirm, None, "");
        assert_eq!((form.focus, form.shows_ring), (Control::Button(0), false));
        form.step(1);
        assert_eq!((form.focus, form.shows_ring), (Control::Button(1), true));
        form.step(1);
        assert_eq!(form.focus, Control::Button(0));
        assert_eq!(form.submit(), Submit::Keyring(String::new()));
    }

    #[test]
    fn the_keys_reach_all_controls() {
        let mut form = keyring(Kind::New, Some(("Unlock at login", true)), "");
        assert_eq!(form.chosen, [true]);
        let order: Vec<Control> = std::iter::from_fn(|| {
            form.step(1);
            Some(form.focus)
        })
        .take(5)
        .collect();
        let expected = [
            Control::Field(1),
            Control::Choice(0),
            Control::Button(0),
            Control::Button(1),
            Control::Field(0),
        ];
        assert_eq!(order, expected);
        form.step(-1);
        assert_eq!(form.focus, Control::Button(1));
    }

    #[test]
    fn the_hint_has_the_most_useful_reason() {
        let mut form = rights();
        form.pam.hear(Said::Tells("Place your finger on the reader".into()));
        assert_eq!(form.hint(), Some("Place your finger on the reader"));
        form.caps_lock = true;
        form.refuse(WRONG.into());
        assert_eq!(form.hint(), Some("Caps Lock is on"));
        form.refuse("The account is locked".into());
        assert_eq!(form.hint(), Some("The account is locked"));
        form.caps_lock = false;
        form.write(0, "o".into());
        assert_eq!(form.hint(), Some("Place your finger on the reader"));
    }

    #[test]
    fn a_wrong_password_shows_the_next_question() {
        let mut form = keyring(Kind::Password, None, "");
        form.write(0, "one".into());
        form.submit();
        assert!(form.check.is_some());
        form.follow(keyring(Kind::Password, None, "The password was wrong").question);
        assert_eq!((form.check, form.hint()), (None, Some("The password was wrong")));
    }

    fn fields(warning: &str) -> Question {
        let field = |label: &str, value: &str, is_optional| Field {
            label: label.into(),
            value: Secret(value.into()),
            is_secret: label != "Name",
            is_optional,
        };
        Question::Fields(Fields {
            warning: warning.into(),
            items: vec![
                field("Name", "ada", false),
                field("Password", "", false),
                field("Code", "", true),
            ],
            choices: vec!["Remember".into(), "Hidden".into()],
            accept: "Connect".into(),
            ..Fields::default()
        })
    }

    #[test]
    fn a_question_can_have_more_fields() {
        let mut form = Form::new(fields(""));
        // The name is there already.
        assert_eq!((form.focus, form.can_submit()), (Control::Field(1), false));
        assert_eq!((form.placeholder(1).as_str(), form.hint()), ("Password", None));
        form.write(0, String::new());
        assert_eq!(form.submit(), Submit::Nothing);
        assert_eq!(form.focus, Control::Field(0));
        form.write(0, "eve".into());
        form.write(1, "tiger".into());
        form.choose(1);
        form.choose(7);
        let texts = ["eve", "tiger", ""].map(|text| Secret(text.into())).to_vec();
        let answer = Answer::Fields { texts, chosen: vec![false, true] };
        assert_eq!(form.press(1), Some(Submit::Answer(answer)));
        // The dots stay, but the user cannot change them.
        form.write(1, "lion".into());
        assert_eq!(form.texts, ["eve", "tiger", ""]);
        assert_eq!((form.can_submit(), form.press(0)), (false, None));
        form.follow(fields("Wrong password"));
        assert_eq!((form.texts[0].as_str(), form.hint()), ("ada", Some("Wrong password")));
        assert_eq!(form.chosen, [false, false]);
    }

    #[test]
    fn a_refusal_removes_only_the_password() {
        let mut form = Form::new(fields(""));
        form.write(1, "tiger".into());
        form.submit();
        form.refuse(FAILED.into());
        assert_eq!((form.texts.concat().as_str(), form.focus), ("ada", Control::Field(1)));
        assert_eq!((form.check, form.hint()), (None, Some(FAILED)));
    }

    #[test]
    fn a_check_can_have_another_question() {
        let asks = |text: &str| Said::Asks { text: text.into(), is_secret: true };
        let mut form = rights();
        form.hear(asks("Password:"));
        form.write(0, "tiger".into());
        assert_eq!(form.submit(), Submit::Password("tiger".into()));
        assert_eq!(form.pam.submit("tiger".into()), Step::Send("tiger".into()));
        assert_eq!(form.texts, ["tiger"]);
        form.hear(asks("Code:"));
        assert_eq!((form.check, form.texts[0].as_str()), (None, ""));
        assert_eq!(form.placeholder(0), "Code");
    }

    #[test]
    fn a_question_can_have_only_buttons() {
        let question = |count| {
            let program = Program { process: "bash".into(), app_id: None };
            Question::Buttons(Buttons {
                names: vec!["Unmount anyway".into(), "Cancel".into()],
                programs: vec![program; count],
                ..Buttons::default()
            })
        };
        let mut form = Form::new(question(1));
        assert_eq!(form.buttons(), ["Cancel", "Unmount anyway"]);
        assert_eq!(form.focus, Control::Button(0));
        form.step(1);
        // A new list of programs does not move the focus.
        form.follow(question(2));
        assert_eq!((form.focus, form.shows_ring), (Control::Button(1), true));
        assert_eq!(form.press(1), Some(Submit::Answer(Answer::Button(0))));
        assert_eq!(form.press(0), Some(Submit::Nothing));
        form.follow(question(1));
        assert_eq!(form.press(0), Some(Submit::Answer(Answer::Button(1))));
    }
}
