//! The look of the dialog.

use std::time::Duration;

use iced::widget::text::Wrapping;
use iced::widget::{button, column, container, row, space, text};
use iced::{Center, Element, Fill, Padding, Size};
use jamb_look::{
    Colors, ICON_SIZE, PANEL_WIDTH, ROW_HEIGHT, SMALL_TEXT_SIZE, SPACE, SPACE_GROUPS, SPACE_INSIDE,
    TEXT_SIZE,
};
use jamb_widgets::form::{Password, check, main_button, with_ring};
use jamb_widgets::{
    BOLD, LINE_HEIGHT, WRAPPING, cut, filled, measure, measure_bold, measure_height, paint,
    progress,
};

use crate::dialog::{Control, FIRST, Form, Message, SECOND};
use crate::wire::{Kind, Question};

/// The width of the content.
const CONTENT: f32 = PANEL_WIDTH - 2.0 * SPACE;

const PROGRAM: &str = "Program";

fn heading(form: &Form) -> &str {
    match &form.question {
        Question::Rights(_) => "Password required",
        Question::Keyring(question) if question.heading.is_empty() => "Password required",
        // GnuPG has a heading for a field.
        Question::Keyring(question) => question.heading.trim_end_matches(':'),
    }
}

fn words(form: &Form) -> &str {
    match &form.question {
        Question::Rights(rights) => &rights.message,
        Question::Keyring(question) => &question.text,
    }
}

fn height_of(words: &str) -> f32 {
    if words.is_empty() { 0.0 } else { measure_height(words, CONTENT).ceil() }
}

/// The height of the hint. An empty one keeps the place of one line, so that the buttons stay where they are.
fn hint_height(form: &Form) -> f32 {
    height_of(form.hint().unwrap_or(" "))
}

/// The height of the box. Its label can need more than one line.
fn choice_height(label: &str) -> f32 {
    let label = measure_height(label, CONTENT - ICON_SIZE - SPACE).ceil();
    label + ROW_HEIGHT - height_of(" ")
}

pub fn size(form: &Form) -> Size {
    let program = if form.program.is_some() { SPACE_INSIDE + ROW_HEIGHT } else { 0.0 };
    let field = match form.kind() {
        Kind::Confirm => 0.0,
        Kind::Password => SPACE + ROW_HEIGHT,
        Kind::New => 2.0 * (SPACE + ROW_HEIGHT),
    };
    let choice = form.choice().map_or(0.0, choice_height);
    let height = SPACE_INSIDE
        + ROW_HEIGHT
        + height_of(words(form))
        + program
        + field
        + LINE_HEIGHT
        + SPACE_INSIDE
        + hint_height(form)
        + SPACE_INSIDE
        + choice
        + SPACE_INSIDE
        + ROW_HEIGHT
        + SPACE;
    Size::new(PANEL_WIDTH, height)
}

pub fn dialog(form: &Form, passed: Option<Duration>, colors: Colors) -> Element<'_, Message> {
    let heading = text(cut(heading(form), CONTENT, measure_bold)).font(BOLD);
    let heading = container(heading.wrapping(Wrapping::None)).center_y(ROW_HEIGHT);
    let words = Some(words(form)).filter(|words| !words.is_empty());
    let words = words.map(|words| text(words).wrapping(WRAPPING).width(CONTENT));
    let program = form.program.as_ref().map(|program| program_row(program, colors));
    let second = (form.kind() == Kind::New).then(|| field(form, Control::Second, colors));
    let first = (form.kind() != Kind::Confirm).then(|| field(form, Control::First, colors));
    let hint = text(form.hint().unwrap_or_default()).wrapping(WRAPPING).width(CONTENT);
    let has_ring = |control| form.shows_ring && form.focus == control;
    let choice = form.choice().map(|label| {
        let message = form.check.is_none().then_some(Message::Choose);
        let choice = check(label, form.chosen, message, has_ring(Control::Choice), colors);
        container(choice).center_y(choice_height(label))
    });
    let content = column![
        heading,
        words,
        program,
        first,
        second,
        progress(passed, CONTENT, colors),
        space().height(SPACE_INSIDE),
        container(hint).height(hint_height(form)),
        space().height(SPACE_INSIDE),
        choice,
        space().height(SPACE_INSIDE),
        buttons(form, colors),
    ];
    let padding = Padding::from([0.0, SPACE]).top(SPACE_INSIDE).bottom(SPACE);
    container(content).padding(padding).into()
}

/// The name of the program that needs the password.
fn program_row((name, process): &(String, Option<String>), colors: Colors) -> Element<'_, Message> {
    let dim = |content| text(content).wrapping(Wrapping::None).color(paint(colors.dim_text));
    let process = process.as_deref().unwrap_or_default();
    let others = measure(PROGRAM, TEXT_SIZE) + measure(process, SMALL_TEXT_SIZE);
    let name = cut(name, CONTENT - others - 2.0 * SPACE_GROUPS, |text| measure(text, TEXT_SIZE));
    let name = text(name).wrapping(Wrapping::None);
    let process = dim(process).size(SMALL_TEXT_SIZE);
    let content = row![dim(PROGRAM), name, process].spacing(SPACE).align_y(Center);
    container(content.height(ROW_HEIGHT)).padding(Padding::ZERO.top(SPACE_INSIDE)).into()
}

fn field(form: &Form, control: Control, colors: Colors) -> Element<'_, Message> {
    let is_secret = form.is_secret();
    let field = if control == Control::Second {
        Password {
            id: SECOND,
            placeholder: "The same password again".into(),
            value: &form.second,
            is_shown: form.is_shown,
            on_input: Message::Second,
            on_submit: Message::Submit,
            on_show: None,
        }
    } else {
        Password {
            id: FIRST,
            placeholder: if form.check.is_some() { "Checking".into() } else { form.placeholder() },
            value: &form.first,
            is_shown: form.is_shown || !is_secret,
            on_input: Message::First,
            on_submit: Message::Submit,
            on_show: is_secret.then_some(Message::Show),
        }
    };
    container(field.view(colors)).padding(Padding::ZERO.top(SPACE)).into()
}

fn buttons(form: &Form, colors: Colors) -> Element<'_, Message> {
    let named = |name| {
        let label = container(text(name).wrapping(Wrapping::None)).center_y(Fill);
        button(label).padding([0.0, SPACE_GROUPS]).height(ROW_HEIGHT)
    };
    let (cancel, accept) = form.buttons();
    let cut = |name, width| cut(name, width, |text| measure(text, TEXT_SIZE));
    let accept = cut(accept, CONTENT / 2.0);
    let rest = CONTENT - SPACE - 4.0 * SPACE_GROUPS - measure(&accept, TEXT_SIZE);
    let cancel = cut(cancel, rest);
    let has_ring = |control| form.shows_ring && form.focus == control;
    let (on_cancel, on_accept) = (has_ring(Control::Cancel), has_ring(Control::Accept));
    let cancel = (!cancel.is_empty()).then(|| {
        let cancel = named(cancel).on_press(Message::Cancel);
        cancel.style(move |_, status| with_ring(filled(false, colors, status), on_cancel, colors))
    });
    let accept = named(accept).on_press_maybe(form.can_submit().then_some(Message::Submit)).style(
        move |_, status| {
            with_ring(main_button(colors.accent_fill, colors, status), on_accept, colors)
        },
    );
    row![space().width(Fill), cancel, accept].spacing(SPACE).into()
}
