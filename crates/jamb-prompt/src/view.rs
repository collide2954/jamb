//! The look of the dialog.

use std::time::Duration;

use iced::widget::text::Wrapping;
use iced::widget::{Column, Row, button, column, container, row, space, text};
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

use crate::dialog::{Control, FIELDS, Form, Message};
use crate::wire::Question;

/// The width of the content.
const CONTENT: f32 = PANEL_WIDTH - 2.0 * SPACE;

const PROGRAM: &str = "Program";

/// The most programs in the list. A longer list could move the buttons off the screen.
const MOST: usize = 5;

fn heading(form: &Form) -> &str {
    let heading = match &form.question {
        Question::Rights(_) => "",
        // GnuPG has a heading for a field.
        Question::Keyring(question) => question.heading.trim_end_matches(':'),
        Question::Fields(question) => &question.heading,
        Question::Buttons(question) => &question.heading,
    };
    if heading.is_empty() { "Password required" } else { heading }
}

fn words(form: &Form) -> &str {
    match &form.question {
        Question::Rights(rights) => &rights.message,
        Question::Keyring(question) => &question.text,
        Question::Fields(question) => &question.text,
        Question::Buttons(question) => &question.text,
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

/// Returns the number of rows with programs. The last one can have the number of the others.
fn program_rows(form: &Form) -> usize {
    form.programs.len().min(MOST)
}

pub fn size(form: &Form) -> Size {
    let count = |count: usize| f32::from(u8::try_from(count).unwrap_or(u8::MAX));
    let programs = match program_rows(form) {
        0 => 0.0,
        rows => SPACE_INSIDE + count(rows) * ROW_HEIGHT,
    };
    let fields = count(form.texts.len()) * (SPACE + ROW_HEIGHT);
    let choices: f32 = form.choices().into_iter().map(choice_height).sum();
    let height = SPACE_INSIDE
        + ROW_HEIGHT
        + height_of(words(form))
        + programs
        + fields
        + LINE_HEIGHT
        + SPACE_INSIDE
        + hint_height(form)
        + SPACE_INSIDE
        + choices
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
    let programs = (!form.programs.is_empty()).then(|| programs(form, colors));
    let fields = (0..form.texts.len()).map(|index| field(form, index, colors));
    let hint = text(form.hint().unwrap_or_default()).wrapping(WRAPPING).width(CONTENT);
    let has_ring = |control| form.shows_ring && form.focus == control;
    let choices = form.choices().into_iter().enumerate().map(|(index, label)| {
        let message = form.check.is_none().then_some(Message::Choose(index));
        let chosen = form.chosen.get(index).is_some_and(|chosen| *chosen);
        let choice = check(label, "", chosen, message, has_ring(Control::Choice(index)), colors);
        container(choice).center_y(choice_height(label)).into()
    });
    let content = column![
        heading,
        words,
        programs,
        Column::with_children(fields),
        progress(passed, CONTENT, colors),
        space().height(SPACE_INSIDE),
        container(hint).height(hint_height(form)),
        space().height(SPACE_INSIDE),
        Column::with_children(choices),
        space().height(SPACE_INSIDE),
        buttons(form, colors),
    ];
    let padding = Padding::from([0.0, SPACE]).top(SPACE_INSIDE).bottom(SPACE);
    container(content).padding(padding).into()
}

/// The names of the programs that need the password, or that still use a drive.
fn programs(form: &Form, colors: Colors) -> Element<'_, Message> {
    let rows = (0..program_rows(form)).filter_map(|index| {
        let hidden = form.programs.len() - index;
        if index + 1 == MOST && hidden > 1 {
            return Some(program_row(index, &format!("and {hidden} more"), "", colors));
        }
        let (name, process) = form.programs.get(index)?;
        Some(program_row(index, name, process.as_deref().unwrap_or_default(), colors))
    });
    container(Column::with_children(rows)).padding(Padding::ZERO.top(SPACE_INSIDE)).into()
}

fn program_row<'a>(
    index: usize,
    name: &str,
    process: &str,
    colors: Colors,
) -> Element<'a, Message> {
    let dim =
        |content: String| text(content).wrapping(Wrapping::None).color(paint(colors.dim_text));
    let label = measure(PROGRAM, TEXT_SIZE).ceil();
    let others = label + measure(process, SMALL_TEXT_SIZE);
    let name = cut(name, CONTENT - others - 2.0 * SPACE_GROUPS, |text| measure(text, TEXT_SIZE));
    let name = text(name).wrapping(Wrapping::None);
    let process = dim(process.to_owned()).size(SMALL_TEXT_SIZE);
    let label = dim(if index == 0 { PROGRAM.into() } else { String::new() }).width(label);
    row![label, name, process].spacing(SPACE).align_y(Center).height(ROW_HEIGHT).into()
}

fn field(form: &Form, index: usize, colors: Colors) -> Element<'_, Message> {
    let is_secret = form.is_secret(index);
    // One button shows all passwords.
    let has_button = is_secret && (0..index).all(|other| !form.is_secret(other));
    let field = Password {
        id: FIELDS.get(index).copied().unwrap_or_default(),
        placeholder: form.placeholder(index),
        value: form.texts.get(index).map_or("", String::as_str),
        is_shown: form.is_shown || !is_secret,
        on_input: move |text| Message::Write(index, text),
        on_submit: Message::Submit,
        on_show: has_button.then_some(Message::Show),
    };
    container(field.view(colors)).padding(Padding::ZERO.top(SPACE)).into()
}

fn buttons(form: &Form, colors: Colors) -> Element<'_, Message> {
    let names = form.buttons();
    let last = names.len().saturating_sub(1);
    // The main button has its whole name first. The others share the rest.
    let count = f32::from(u8::try_from(last).unwrap_or(u8::MAX)).max(1.0);
    let measured = |name: &str| measure(name, TEXT_SIZE);
    let main = cut(names.last().copied().unwrap_or_default(), CONTENT / 2.0, measured);
    let rest = CONTENT - measured(&main) - 2.0 * SPACE_GROUPS;
    let width = rest / count - SPACE - 2.0 * SPACE_GROUPS;
    let is_dangerous = matches!(&form.question, Question::Buttons(it) if it.is_dangerous);
    let color = if is_dangerous { colors.danger_fill } else { colors.accent_fill };
    let buttons = names.into_iter().enumerate().map(|(index, name)| {
        let is_main = index == last;
        let name = if is_main { main.clone() } else { cut(name, width, measured) };
        let label = container(text(name).wrapping(Wrapping::None)).center_y(Fill);
        let is_active = !is_main || form.can_submit();
        let has_ring = form.shows_ring && form.focus == Control::Button(index);
        let button = button(label).padding([0.0, SPACE_GROUPS]).height(ROW_HEIGHT);
        button
            .on_press_maybe(is_active.then_some(Message::Click(index)))
            .style(move |_, status| {
                let style = if is_main {
                    main_button(color, colors, status)
                } else {
                    filled(false, colors, status)
                };
                with_ring(style, has_ring, colors)
            })
            .into()
    });
    let buttons = Row::with_children(buttons).spacing(SPACE);
    row![space().width(Fill), buttons].into()
}
