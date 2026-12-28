//! The look of a panel.

use iced::widget::text::Wrapping;
use iced::widget::{Column, button, column, container, mouse_area, row, space, text, text_input};
use iced::{Background, Border, Center, Element, Fill, Padding, Shrink};
use jamb_control::Level;
use jamb_look::{
    Color, Colors, ICON_SIZE, PANEL_WIDTH, RADIUS, RING_WIDTH, ROW_HEIGHT, SMALL_TEXT_SIZE, SPACE,
    SPACE_GROUPS, SPACE_INSIDE, TEXT_SIZE,
};
use jamb_widgets::slider::slider;
use jamb_widgets::{
    BOLD, Icon, LINE, WRAPPING, cut, fill, filled, flat, icon, line, measure, measure_bold,
    measure_height, paint, scroll, status,
};

use crate::Message;
use crate::network::Field;
use crate::question::Question;
use crate::row::{Row, Shape, Target, height, scrolls};

/// The name of the scrolling area.
pub const ROWS: &str = "rows";

/// The name of the password field for the focus.
pub const FIELD: &str = "password";

/// The width of the content of a row in a long list.
const CONTENT_WIDTH: f32 = PANEL_WIDTH - 6.0 * SPACE_INSIDE;

/// The size of a number that the user compares or types, and the height of its line.
const CODE_SIZE: f32 = 24.0;
const CODE_HEIGHT: f32 = 44.0;

/// The width of a longer text.
const TEXT_WIDTH: f32 = PANEL_WIDTH - 2.0 * SPACE;

/// The width of the name of an app beside its volume.
const NAME_WIDTH: f32 = 112.0;

/// The size of a switch, and of the round part in it.
const SWITCH_WIDTH: f32 = 28.0;
const SWITCH_HEIGHT: f32 = 16.0;
const KNOB: f32 = 12.0;

pub fn rows_height(rows: &[Row]) -> f32 {
    height(rows) + 2.0 * SPACE_INSIDE
}

pub fn question_height(question: &Question, windows: usize) -> f32 {
    let text = measure_height(&question.text(windows), TEXT_WIDTH).ceil();
    let code = if question.code().is_some() { CODE_HEIGHT } else { 0.0 };
    SPACE_INSIDE + ROW_HEIGHT + text + code + SPACE_GROUPS + ROW_HEIGHT + SPACE
}

pub fn error_height(error: &str) -> f32 {
    LINE + 2.0 * SPACE + measure_height(error, TEXT_WIDTH).ceil()
}

/// Adds the last error at the bottom.
pub fn with_error<'a>(
    content: Element<'a, Message>,
    error: Option<&'a str>,
    colors: Colors,
) -> Element<'a, Message> {
    let error = error.map(|error| {
        let error = text(error).wrapping(WRAPPING).width(TEXT_WIDTH);
        column![line(colors), container(error).padding(SPACE)]
    });
    column![content, error].into()
}

pub fn rows<'a>(
    rows: &'a [Row],
    selected: Option<Target>,
    field: Option<&'a Field>,
    colors: Colors,
) -> Element<'a, Message> {
    let content = rows.iter().map(|row| {
        let is_selected = row.target.is_some() && row.target == selected;
        match (&row.shape, field) {
            (Shape::Field, Some(field)) => password(field, colors),
            _ => view(row, is_selected, colors),
        }
    });
    // The mark for the place in a long list needs room at the right.
    let room = if scrolls(rows) { 2.0 * SPACE_INSIDE } else { 0.0 };
    let content = Column::with_children(content).width(Fill).padding(Padding::ZERO.right(room));
    let list = scroll(content.into(), colors)
        .id(ROWS)
        .height(height(rows))
        .on_scroll(|view| Message::Scroll(view.absolute_offset().y));
    container(list).padding(SPACE_INSIDE).width(Fill).into()
}

/// The colors of a row.
#[derive(Clone, Copy)]
struct Paint {
    text: Color,
    dim: Color,
    selected: bool,
    colors: Colors,
}

fn view(row: &Row, selected: bool, colors: Colors) -> Element<'_, Message> {
    let (text_color, dim) = if selected {
        (colors.fill_text, colors.fill_text)
    } else {
        (colors.text, colors.dim_text)
    };
    let paint = Paint { text: text_color, dim, selected, colors };
    match (&row.shape, row.target) {
        (Shape::Line, _) => container(line(colors)).padding([SPACE_INSIDE, 0.0]).into(),
        (Shape::Heading(name), _) => plain(text(*name).font(BOLD).into()),
        (Shape::Nothing(words), _) => {
            plain(text(*words).color(jamb_widgets::paint(colors.dim_text)).into())
        }
        (Shape::Fact { icon: shape, name, detail }, _) => {
            let shape = container(icon(*shape)).center_x(ROW_HEIGHT);
            let content = row![shape, text(name), space().width(Fill), paint.small(detail)];
            let content = content.spacing(SPACE).height(ROW_HEIGHT).align_y(Center);
            container(content).padding(Padding::ZERO.right(SPACE_INSIDE)).into()
        }
        (Shape::Level { name, level }, Some(target)) => {
            level_row(name.as_deref(), *level, target, paint)
        }
        (Shape::Choice { name, detail, chosen }, target) => {
            let check = chosen.then(|| icon(Icon::Check));
            let room = CONTENT_WIDTH - measure(detail, SMALL_TEXT_SIZE) - ICON_SIZE - 2.0 * SPACE;
            let name = text(cut(name, room, |text| measure(text, TEXT_SIZE)));
            let name = name.wrapping(Wrapping::None);
            let content = row![name, space().width(Fill), paint.small(detail), check];
            pressed(content.spacing(SPACE).align_y(Center).into(), target, paint)
        }
        (Shape::Switch { name, keys, on }, target) => {
            let content =
                row![text(*name), space().width(Fill), paint.small(keys), switch(*on, paint)];
            pressed(content.spacing(SPACE).align_y(Center).into(), target, paint)
        }
        (Shape::Action { name, keys }, target) => {
            let content = row![text(*name), space().width(Fill), paint.small(keys)];
            pressed(content.spacing(SPACE).align_y(Center).into(), target, paint)
        }
        (Shape::Place { icon: shape, name, detail, chosen, locked }, target) => {
            let mark = if *chosen {
                Some(icon(Icon::Check))
            } else {
                locked.then(|| icon(Icon::Lock).color(jamb_widgets::paint(paint.dim)))
            };
            let room = CONTENT_WIDTH - measure(detail, SMALL_TEXT_SIZE) - 2.0 * ICON_SIZE;
            let name = text(cut(name, room - 3.0 * SPACE, |text| measure(text, TEXT_SIZE)));
            let name = name.wrapping(Wrapping::None);
            let content = row![
                jamb_widgets::network(*shape, paint.text),
                name,
                space().width(Fill),
                paint.small(detail),
                mark
            ];
            let row = pressed(content.spacing(SPACE).align_y(Center).into(), target, paint);
            let row = mouse_area(row);
            match target {
                Some(target) => row.on_right_press(Message::Remove(target)).into(),
                None => row.into(),
            }
        }
        (Shape::Problem(words), _) => {
            let start = ICON_SIZE + SPACE + SPACE_INSIDE;
            let words = container(text(words).wrapping(Wrapping::None)).center_y(ROW_HEIGHT);
            words.padding(Padding::ZERO.left(start)).into()
        }
        (Shape::Level { .. }, None) | (Shape::Field, _) => space().height(ROW_HEIGHT).into(),
    }
}

impl Paint {
    fn small<'a>(&self, content: &'a str) -> Element<'a, Message> {
        let content = text(content).size(SMALL_TEXT_SIZE).wrapping(Wrapping::None);
        content.color(paint(self.dim)).into()
    }
}

/// The field below a network, in line with the names.
fn password(field: &Field, colors: Colors) -> Element<'_, Message> {
    let input = text_input("Password", &field.password)
        .id(FIELD)
        .secure(!field.is_shown)
        .on_input(Message::Password)
        .on_paste(Message::Password)
        .on_submit(Message::Join)
        .size(TEXT_SIZE)
        .padding([0.0, SPACE])
        .width(Fill)
        .style(move |_, _| text_input::Style {
            background: Background::Color(iced::Color::TRANSPARENT),
            border: Border::default(),
            icon: paint(colors.text),
            placeholder: paint(colors.dim_text),
            value: paint(colors.text),
            selection: paint(colors.accent.with_opacity(0.3)),
        });
    let eye = if field.is_shown { Icon::EyeOff } else { Icon::Eye };
    let eye = button(container(icon(eye)).center(Fill))
        .padding(0)
        .width(ROW_HEIGHT)
        .height(ROW_HEIGHT - 2.0 * LINE)
        .on_press(Message::ShowPassword)
        .style(move |_, status| flat(colors, false, status));
    let area = container(row![input, eye].align_y(Center)).center_y(ROW_HEIGHT).width(Fill).style(
        move |_| container::Style {
            border: Border::default().rounded(RADIUS).width(LINE).color(paint(colors.line)),
            ..container::Style::default()
        },
    );
    let connect = button(container(text("Connect")).center_y(Fill))
        .padding([0.0, SPACE])
        .height(ROW_HEIGHT)
        .on_press(Message::Join)
        .style(move |_, status| filled(false, colors, status));
    let start = ICON_SIZE + SPACE + SPACE_INSIDE;
    let padding = Padding::from(SPACE_INSIDE).left(start);
    container(row![area, connect].spacing(SPACE).align_y(Center)).padding(padding).into()
}

/// A row that only shows something.
fn plain(content: Element<'_, Message>) -> Element<'_, Message> {
    container(content).padding([0.0, SPACE_INSIDE]).width(Fill).center_y(ROW_HEIGHT).into()
}

/// A row that a click runs.
fn pressed(
    content: Element<'_, Message>,
    target: Option<Target>,
    paint: Paint,
) -> Element<'_, Message> {
    let Paint { text: color, selected, colors, .. } = paint;
    button(container(content).center_y(Fill))
        .padding([0.0, SPACE_INSIDE])
        .width(Fill)
        .height(ROW_HEIGHT)
        .on_press_maybe(target.map(Message::Click))
        .style(move |_, status| {
            let style =
                if selected { fill(colors.accent_fill) } else { flat(colors, false, status) };
            let border = Border::default().rounded(RADIUS);
            button::Style { text_color: jamb_widgets::paint(color), border, ..style }
        })
        .into()
}

/// A level with its line. A click on the icon of a volume turns the sound off or on.
fn level_row(
    name: Option<&str>,
    level: Level,
    target: Target,
    paint: Paint,
) -> Element<'_, Message> {
    let Paint { text: text_color, dim, selected, colors } = paint;
    let color = if level.muted { dim } else { text_color };
    let shape = icon(status::level(level)).color(jamb_widgets::paint(color));
    let shape: Element<'_, Message> = if matches!(target, Target::Volume(_)) {
        button(container(shape).center(Fill))
            .padding(0)
            .width(ROW_HEIGHT)
            .height(ROW_HEIGHT)
            .on_press(Message::Click(target))
            .style(move |_, status| {
                let is_flat = status == button::Status::Active || !selected;
                if is_flat { flat(colors, false, status) } else { filled(true, colors, status) }
            })
            .into()
    } else {
        container(shape).center_x(ROW_HEIGHT).into()
    };
    let name = name.map(|name| {
        let name = cut(name, NAME_WIDTH, |text| measure(text, TEXT_SIZE));
        text(name).width(NAME_WIDTH).wrapping(Wrapping::None).color(jamb_widgets::paint(color))
    });
    let rest = if selected { colors.fill_text.with_opacity(0.4) } else { colors.selected };
    let handle = slider(
        level.percent,
        jamb_widgets::paint(color),
        jamb_widgets::paint(rest),
        move |percent| Message::Level(target, percent),
    );
    let widest = measure("100%", TEXT_SIZE).ceil();
    let number = text(format!("{}%", level.percent)).color(jamb_widgets::paint(color));
    let number = number.width(widest).align_x(iced::Alignment::End);
    // The icon has some space of its own.
    let content = row![shape, name, handle, number].spacing(SPACE).align_y(Center);
    let background = selected.then(|| jamb_widgets::paint(colors.accent_fill).into());
    container(content)
        .padding(Padding::ZERO.right(SPACE_INSIDE))
        .width(Fill)
        .height(ROW_HEIGHT)
        .style(move |_| container::Style {
            background,
            border: Border::default().rounded(RADIUS),
            ..container::Style::default()
        })
        .into()
}

fn switch<'a>(on: bool, paint: Paint) -> Element<'a, Message> {
    let Paint { selected, colors, .. } = paint;
    let (track, knob) = match (on, selected) {
        (true, false) => (colors.accent_fill, colors.fill_text),
        (false, false) => (colors.selected, colors.dim_text),
        (true, true) => (colors.fill_text, colors.accent_fill),
        (false, true) => (colors.fill_text.with_opacity(0.4), colors.fill_text),
    };
    let round = |color: Color, height: f32| container::Style {
        border: Border::default().rounded(height / 2.0),
        ..jamb_widgets::paint(color).into()
    };
    let knob = container(space()).width(KNOB).height(KNOB).style(move |_| round(knob, KNOB));
    let place = if on { iced::Alignment::End } else { iced::Alignment::Start };
    container(knob)
        .padding([0.0, (SWITCH_HEIGHT - KNOB) / 2.0])
        .width(SWITCH_WIDTH)
        .height(SWITCH_HEIGHT)
        .align_x(place)
        .align_y(Center)
        .style(move |_| round(track, SWITCH_HEIGHT))
        .into()
}

pub fn question(question: &Question, windows: usize, colors: Colors) -> Element<'_, Message> {
    let heading = question.heading();
    let heading = cut(&heading, TEXT_WIDTH, measure_bold);
    let heading = text(heading).font(BOLD).wrapping(Wrapping::None);
    let heading = container(heading).center_y(ROW_HEIGHT);
    let words = text(question.text(windows)).wrapping(WRAPPING).width(TEXT_WIDTH);
    let code = question
        .code()
        .map(|code| container(text(code).size(CODE_SIZE)).center_x(Fill).align_bottom(CODE_HEIGHT));
    let (is_on_button, ring) = (question.is_on_button, question.shows_ring);
    let named = |name| button(container(text(name)).center_y(Fill)).padding([0.0, SPACE_GROUPS]);
    let with_ring = move |style: button::Style, has_ring: bool| {
        let border = style.border.rounded(RADIUS);
        let ring = border.width(RING_WIDTH).color(paint(colors.accent));
        button::Style { border: if has_ring { ring } else { border }, ..style }
    };
    let cancel = named("Cancel")
        .height(ROW_HEIGHT)
        .on_press(Message::Cancel)
        .style(move |_, status| with_ring(filled(false, colors, status), ring && !is_on_button));
    let color = if question.is_dangerous() { colors.danger_fill } else { colors.accent_fill };
    let confirm = question.button().map(|name| {
        named(name).height(ROW_HEIGHT).on_press(Message::Confirm).style(move |_, status| {
            let pointed = matches!(status, button::Status::Hovered | button::Status::Pressed);
            let light = colors.fill_text.with_opacity(if pointed { 0.1 } else { 0.0 });
            let style = fill(light.over(color));
            let style = button::Style { text_color: paint(colors.fill_text), ..style };
            with_ring(style, ring && is_on_button)
        })
    });
    let buttons = row![space().width(Fill), cancel, confirm].spacing(SPACE).height(Shrink);
    let gap = space().height(SPACE_GROUPS);
    let padding = Padding::from([0.0, SPACE]).top(SPACE_INSIDE).bottom(SPACE);
    container(column![heading, words, code, gap, buttons]).padding(padding).into()
}
