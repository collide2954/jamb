//! The dialog. It is a process of its own that ends with its question, so a password stays in memory only for a short time.

use std::io::{self, Write};
use std::time::Instant;
use std::{mem, thread};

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
use crate::wire::{Answer, Keyring, Kind, Question};

/// The names of the fields for the focus.
pub const FIRST: &str = "password";
pub const SECOND: &str = "again";

const WRONG: &str = "Wrong password";
const FAILED: &str = "The password could not be checked";

/// A control that the keys can reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    First,
    /// The field in which the user types a new password again.
    Second,
    Choice,
    Cancel,
    Accept,
}

/// The content of the dialog.
#[expect(clippy::struct_excessive_bools, reason = "Each of them changes without the others")]
#[derive(Debug)]
pub struct Form {
    pub question: Question,
    /// The name of the program, and that of its process if it is another one.
    pub program: Option<(String, Option<String>)>,
    pub first: String,
    pub second: String,
    pub is_shown: bool,
    pub chosen: bool,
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
    /// The answer to the question of a program.
    Answer(String),
}

impl Form {
    pub fn new(question: Question) -> Self {
        let mut form = Self {
            program: None,
            first: String::new(),
            second: String::new(),
            is_shown: false,
            chosen: false,
            focus: Control::First,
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
        self.question = question;
        self.start();
    }

    fn start(&mut self) {
        self.clear();
        self.check = None;
        if let Question::Keyring(question) = &self.question {
            self.chosen = question.choice.as_ref().is_some_and(|(_, chosen)| *chosen);
            self.refusal = Some(question.warning.clone()).filter(|warning| !warning.is_empty());
        }
        self.focus_first();
    }

    /// Moves the focus to the first field. Without one, it goes to the button that changes nothing, because the user can
    /// press a key for the window below an unexpected question.
    fn focus_first(&mut self) {
        let is_first = |control: &Control| matches!(control, Control::First | Control::Cancel);
        self.focus = self.controls().into_iter().find(is_first).unwrap_or(Control::Accept);
        self.shows_ring = false;
    }

    fn clear(&mut self) {
        self.first.clear();
        self.second.clear();
        self.is_warned = false;
    }

    pub fn keyring(&self) -> Option<&Keyring> {
        match &self.question {
            Question::Keyring(question) => Some(question),
            Question::Rights(_) => None,
        }
    }

    pub fn kind(&self) -> Kind {
        self.keyring().map_or(Kind::Password, |question| question.kind)
    }

    /// Returns the label of the box.
    pub fn choice(&self) -> Option<&str> {
        self.keyring()?.choice.as_ref().map(|(label, _)| label.as_str())
    }

    /// Returns the names of both buttons. The first one can be empty.
    pub fn buttons(&self) -> (&str, &str) {
        self.keyring()
            .map_or(("Cancel", "Continue"), |question| (&question.cancel, &question.accept))
    }

    /// Returns the controls in their order for the keys.
    fn controls(&self) -> Vec<Control> {
        let controls = [
            (Control::First, self.kind() != Kind::Confirm),
            (Control::Second, self.kind() == Kind::New),
            (Control::Choice, self.choice().is_some()),
            (Control::Cancel, !self.buttons().0.is_empty()),
            (Control::Accept, true),
        ];
        controls.into_iter().filter(|(_, exists)| *exists).map(|(control, _)| control).collect()
    }

    fn step(&mut self, by: isize) {
        let controls = self.controls();
        let index = controls.iter().position(|control| *control == self.focus).unwrap_or(0);
        let next = index.cast_signed() + by;
        if let Some(control) =
            controls.get(next.rem_euclid(controls.len().cast_signed()).unsigned_abs())
        {
            self.focus = *control;
            self.shows_ring = true;
        }
    }

    /// The main button does something.
    pub fn can_submit(&self) -> bool {
        self.check.is_none() && (self.kind() != Kind::Password || !self.first.is_empty())
    }

    /// The text below the field.
    pub fn hint(&self) -> Option<&str> {
        let refusal = self.refusal.as_deref();
        if self.caps_lock && refusal.is_none_or(|refusal| refusal == WRONG) {
            return Some("Caps Lock is on");
        }
        refusal.or_else(|| self.pam.message())
    }

    pub fn placeholder(&self) -> String {
        let Question::Rights(rights) = &self.question else {
            return if self.kind() == Kind::New { "New password" } else { "Password" }.into();
        };
        match self.pam.question() {
            // PAM can want something else, such as the code of another device.
            Some((text, _)) if !is_usual(text) => text.trim_end_matches(':').to_owned(),
            _ if rights.is_other => format!("Password of {}", rights.user),
            _ => "Password".into(),
        }
    }

    /// The field hides its text.
    pub fn is_secret(&self) -> bool {
        self.pam.question().is_none_or(|(_, is_secret)| is_secret)
    }

    pub fn submit(&mut self) -> Submit {
        if !self.can_submit() {
            return Submit::Nothing;
        }
        if self.kind() == Kind::New {
            if self.first != self.second {
                self.focus = Control::Second;
                // The first Enter only leads to the second field.
                if !self.second.is_empty() {
                    self.refusal = Some("The passwords are different".into());
                }
                self.second.clear();
                return Submit::Nothing;
            }
            if self.first.is_empty() && !self.is_warned {
                self.is_warned = true;
                self.refusal =
                    Some("An empty password protects nothing. Continue again to use it.".into());
                return Submit::Nothing;
            }
        }
        self.refusal = None;
        self.check = Some(Instant::now());
        let password = mem::take(&mut self.first);
        self.clear();
        self.focus_first();
        match self.question {
            Question::Rights(_) => Submit::Password(password),
            Question::Keyring(_) => Submit::Answer(password),
        }
    }

    /// Follows a change of a field. During a check, the text would be lost.
    fn write(&mut self, field: Control, text: String) {
        if self.check.is_some() {
            return;
        }
        *(if field == Control::Second { &mut self.second } else { &mut self.first }) = text;
        self.focus = field;
        self.shows_ring = false;
        self.refusal = None;
    }

    fn choose(&mut self) {
        if self.check.is_none() {
            self.chosen = !self.chosen;
        }
    }

    fn refuse(&mut self, reason: String) {
        self.check = None;
        self.refusal = Some(reason);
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
    First(String),
    Second(String),
    Show,
    Choose,
    /// The user has pressed or released a button of the mouse.
    Pointed,
    /// The field with the focus after that. A click beside both fields removes it.
    Focused(Option<Control>),
    Step(isize),
    /// Enter, or Space outside a field.
    Press,
    Cancel,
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
    iced::application(boot, Dialog::update, Dialog::view)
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
        .subscription(Dialog::subscription)
        .run()?;
    Ok(())
}

impl Dialog {
    /// Reads the name of the program, and starts the first check.
    fn start(&mut self) {
        let program = match &self.form.question {
            Question::Rights(rights) => rights.program.as_ref(),
            Question::Keyring(question) => question.program.as_ref(),
        };
        self.form.program =
            program.map(|program| program.names(&jamb_apps::load(&Languages::of_user())));
        self.form.caps_lock = self.state.caps_lock;
        self.start_check();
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

    /// Moves the focus of iced to the field, or away from both.
    fn focus(&self) -> Task<Message> {
        operation::focus(match self.form.focus {
            Control::First => FIRST,
            Control::Second => SECOND,
            Control::Choice | Control::Cancel | Control::Accept => "",
        })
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
                return self.focus();
            }
            Message::Said(number, said) => {
                if number == self.checks {
                    let step = form.pam.hear(said);
                    return self.act(step);
                }
            }
            Message::First(text) => form.write(Control::First, text),
            Message::Second(text) => form.write(Control::Second, text),
            Message::Show => {
                form.is_shown = !form.is_shown;
                return self.focus();
            }
            Message::Choose => {
                form.choose();
                return self.focus();
            }
            Message::Pointed => {
                let focused = iced::advanced::widget::operate(find_focused()).collect();
                return focused.map(|ids: Vec<Id>| {
                    let control = ids.first().map(|id| {
                        if *id == Id::new(SECOND) { Control::Second } else { Control::First }
                    });
                    Message::Focused(control)
                });
            }
            Message::Focused(Some(control)) => {
                form.focus = control;
                form.shows_ring = false;
            }
            Message::Focused(None) => return self.focus(),
            Message::Step(by) => {
                form.step(by);
                return self.focus();
            }
            Message::Press => match form.focus {
                Control::Choice => form.choose(),
                Control::Cancel => return iced::exit(),
                Control::First | Control::Second | Control::Accept => return self.submit(),
            },
            Message::Submit => return self.submit(),
            Message::Frame(frame) => self.frame = frame,
        }
        Task::none()
    }

    fn submit(&mut self) -> Task<Message> {
        let result = match self.form.submit() {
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
            Submit::Answer(password) => self.answer(&password),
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
        send(&Answer::Yes { exchange, chosen: self.form.chosen, strength: strength(password) })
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
            Key::Named(Named::Enter | Named::Space) if is_free => Some(Message::Press),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exchange::{Key, Zeros};
    use crate::wire::Rights;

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
        assert_eq!(form.placeholder(), "Password of root");
        form.pam.hear(asks("Password:", true));
        assert_eq!(form.placeholder(), "Password of root");
        form.pam.hear(asks("Code of the phone:", false));
        assert_eq!((form.placeholder().as_str(), form.is_secret()), ("Code of the phone", false));
        assert_eq!(keyring(Kind::Password, None, "").placeholder(), "Password");
        assert_eq!(keyring(Kind::New, None, "").placeholder(), "New password");
    }

    #[test]
    fn an_empty_password_is_no_answer() {
        let mut form = rights();
        assert_eq!(form.submit(), Submit::Nothing);
        form.write(Control::First, "one".into());
        assert_eq!(form.submit(), Submit::Password("one".into()));
        // The check still runs.
        form.write(Control::First, "two".into());
        assert_eq!(form.submit(), Submit::Nothing);
        assert_eq!(form.first, "");
    }

    #[test]
    fn a_new_password_needs_two_equal_fields() {
        let mut form = keyring(Kind::New, None, "");
        form.write(Control::First, "one".into());
        assert_eq!(form.submit(), Submit::Nothing);
        assert_eq!((form.focus, form.hint()), (Control::Second, None));
        form.write(Control::Second, "two".into());
        assert_eq!(form.submit(), Submit::Nothing);
        assert_eq!((form.second.as_str(), form.hint()), ("", Some("The passwords are different")));
        form.write(Control::Second, "one".into());
        assert_eq!(form.submit(), Submit::Answer("one".into()));
    }

    #[test]
    fn a_new_password_is_empty_only_after_a_warning() {
        let mut form = keyring(Kind::New, None, "");
        assert_eq!(form.submit(), Submit::Nothing);
        assert!(form.hint().unwrap().starts_with("An empty password"));
        assert_eq!(form.submit(), Submit::Answer(String::new()));
    }

    #[test]
    fn only_an_empty_password_has_no_strength() {
        assert_eq!([strength(""), strength("é"), strength("correct horse")], [0, 1, 10]);
    }

    #[test]
    fn a_question_without_a_password_starts_on_the_button_that_changes_nothing() {
        let mut form = keyring(Kind::Confirm, None, "");
        assert_eq!((form.focus, form.shows_ring), (Control::Cancel, false));
        form.step(1);
        assert_eq!((form.focus, form.shows_ring), (Control::Accept, true));
        form.step(1);
        assert_eq!(form.focus, Control::Cancel);
        assert_eq!(form.submit(), Submit::Answer(String::new()));
    }

    #[test]
    fn the_keys_reach_all_controls() {
        let mut form = keyring(Kind::New, Some(("Unlock at login", true)), "");
        assert!(form.chosen);
        let order: Vec<Control> = std::iter::from_fn(|| {
            form.step(1);
            Some(form.focus)
        })
        .take(5)
        .collect();
        let expected =
            [Control::Second, Control::Choice, Control::Cancel, Control::Accept, Control::First];
        assert_eq!(order, expected);
        form.step(-1);
        assert_eq!(form.focus, Control::Accept);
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
        form.write(Control::First, "o".into());
        assert_eq!(form.hint(), Some("Place your finger on the reader"));
    }

    #[test]
    fn a_wrong_password_shows_the_next_question() {
        let mut form = keyring(Kind::Password, None, "");
        form.write(Control::First, "one".into());
        form.submit();
        assert!(form.check.is_some());
        form.follow(keyring(Kind::Password, None, "The password was wrong").question);
        assert_eq!((form.check, form.hint()), (None, Some("The password was wrong")));
    }
}
