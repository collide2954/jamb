//! The look of a panel.

use iced::widget::text::Wrapping;
use iced::widget::{Column, button, column, container, mouse_area, row, space, text};
use iced::{Border, Center, Element, Fill, Padding, Shrink};
use jamb_control::Level;
use jamb_look::{
    Color, Colors, ICON_SIZE, PANEL_WIDTH, RADIUS, ROW_HEIGHT, SMALL_TEXT_SIZE, SPACE,
    SPACE_GROUPS, SPACE_INSIDE, TEXT_SIZE,
};
use jamb_widgets::form::{Password, main_button, with_ring};
use jamb_widgets::slider::slider;
use jamb_widgets::{
    BOLD, Icon, LINE, WRAPPING, cut, fill, filled, flat, icon, line, measure, measure_bold,
    measure_height, paint, scroll, status,
};

use crate::Message;
use crate::network::Field;
use crate::question::Question;
use crate::row::{Row, Shape, Target, height};

/// The name of the scrolling area.
pub const ROWS: &str = "rows";

/// The name of the password field for the focus.
pub const FIELD: &str = "password";

/// The width of the content of a row.
const CONTENT_WIDTH: f32 = PANEL_WIDTH - 4.0 * SPACE_INSIDE;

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
    let text = question.text(windows);
    let text = if text.is_empty() { 0.0 } else { measure_height(&text, TEXT_WIDTH).ceil() };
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
    // The mark for the place in a long list is between the rows and the edge of the panel.
    let room = Padding::ZERO.right(SPACE_INSIDE);
    let content = Column::with_children(content).width(Fill).padding(room);
    let list = scroll(content.into(), colors)
        .id(ROWS)
        .height(height(rows))
        .on_scroll(|view| Message::Scroll(view.absolute_offset().y));
    container(list).padding(Padding::from(SPACE_INSIDE).right(0.0)).width(Fill).into()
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
        (Shape::Skeleton(shape), _) => shape.view(colors),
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
        (Shape::Switch { name, detail, on }, target) => {
            let content =
                row![text(*name), space().width(Fill), paint.small(detail), switch(*on, paint)];
            pressed(content.spacing(SPACE).align_y(Center).into(), target, paint)
        }
        (Shape::Action { name, keys }, target) => {
            let content = row![text(*name), space().width(Fill), paint.small(keys)];
            pressed(content.spacing(SPACE).align_y(Center).into(), target, paint)
        }
        (Shape::Place { icon: shape, name, detail, chosen }, target) => {
            let mark = chosen.then(|| icon(Icon::Check));
            let room = CONTENT_WIDTH - measure(detail, SMALL_TEXT_SIZE) - 2.0 * ICON_SIZE;
            let name = text(cut(name, room - 3.0 * SPACE, |text| measure(text, TEXT_SIZE)));
            // A row without a target only keeps its place.
            let color = if target.is_some() { paint.text } else { paint.dim };
            let name = name.wrapping(Wrapping::None).color(jamb_widgets::paint(color));
            let content = row![
                jamb_widgets::network(*shape, color),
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
    let area = Password {
        id: FIELD,
        placeholder: "Password".into(),
        value: &field.password,
        is_shown: field.is_shown,
        on_input: Message::Password,
        on_submit: Message::Join,
        on_show: Some(Message::ShowPassword),
    };
    let connect = button(container(text("Connect")).center_y(Fill))
        .padding([0.0, SPACE])
        .height(ROW_HEIGHT)
        .on_press(Message::Join)
        .style(move |_, status| filled(false, colors, status));
    let start = ICON_SIZE + SPACE + SPACE_INSIDE;
    let padding = Padding::from(SPACE_INSIDE).left(start);
    container(row![area.view(colors), connect].spacing(SPACE).align_y(Center))
        .padding(padding)
        .into()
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
    let padding = Padding::from([0.0, SPACE_INSIDE]);
    match target {
        Some(target) => row_button(content, Message::Click(target), padding, paint),
        None => container(content).padding(padding).width(Fill).center_y(ROW_HEIGHT).into(),
    }
}

/// A row in which a click at any point has the same result, unless it hits a control.
fn row_button(
    content: Element<'_, Message>,
    message: Message,
    padding: Padding,
    paint: Paint,
) -> Element<'_, Message> {
    let Paint { text: color, selected, colors, .. } = paint;
    button(container(content).center_y(Fill))
        .padding(padding)
        .width(Fill)
        .height(ROW_HEIGHT)
        .on_press(message)
        .style(move |_, status| {
            let style =
                if selected { fill(colors.accent_fill) } else { flat(colors, false, status) };
            let border = Border::default().rounded(RADIUS);
            button::Style { text_color: jamb_widgets::paint(color), border, ..style }
        })
        .into()
}

/// A level with its line. A click on the icon of a volume turns the sound off or on, and a click beside both selects the row for
/// the keys.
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
    let padding = Padding::ZERO.right(SPACE_INSIDE);
    row_button(content.into(), Message::Select(target), padding, paint)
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
    let words = question.text(windows);
    let words = (!words.is_empty()).then(|| text(words).wrapping(WRAPPING).width(TEXT_WIDTH));
    let code = question
        .code()
        .map(|code| container(text(code).size(CODE_SIZE)).center_x(Fill).align_bottom(CODE_HEIGHT));
    let (is_on_button, ring) = (question.is_on_button, question.shows_ring);
    let named = |name| button(container(text(name)).center_y(Fill)).padding([0.0, SPACE_GROUPS]);
    let cancel =
        named("Cancel").height(ROW_HEIGHT).on_press(Message::Cancel).style(move |_, status| {
            with_ring(filled(false, colors, status), ring && !is_on_button, colors)
        });
    let color = if question.is_dangerous() { colors.danger_fill } else { colors.accent_fill };
    let confirm = question.button().map(|name| {
        named(name).height(ROW_HEIGHT).on_press(Message::Confirm).style(move |_, status| {
            with_ring(main_button(color, colors, status), ring && is_on_button, colors)
        })
    });
    let buttons = row![space().width(Fill), cancel, confirm].spacing(SPACE).height(Shrink);
    let gap = space().height(SPACE_GROUPS);
    let padding = Padding::from([0.0, SPACE]).top(SPACE_INSIDE).bottom(SPACE);
    container(column![heading, words, code, gap, buttons]).padding(padding).into()
}

#[cfg(test)]
mod tests {
    use iced::{Point, Size};
    use jamb_control::{Device, Scheme};
    use jamb_widgets::testing::click;

    use super::*;

    const LEFT: f32 = SPACE_INSIDE + 1.0;
    const RIGHT: f32 = PANEL_WIDTH - SPACE_INSIDE - 1.0;

    /// Clicks at a position in the first row, and returns the message.
    fn click_on(shape: Shape, target: Target, x: f32, y: f32) -> String {
        let list = [shape.with(target)];
        let view = rows(&list, None, None, jamb_look::colors(Scheme::Light));
        let size = Size::new(PANEL_WIDTH, rows_height(&list));
        format!("{:?}", click(view, size, Point::new(x, SPACE_INSIDE + y)))
    }

    #[test]
    fn a_click_anywhere_in_a_row_runs_it() {
        let name = || "A".to_owned();
        let shapes = [
            Shape::Choice { name: name(), detail: "", chosen: false },
            Shape::Switch { name: "A", detail: String::new(), on: true },
            Shape::Action { name: "A", keys: String::new() },
            Shape::Place { icon: Icon::Wifi, name: name(), detail: String::new(), chosen: true },
        ];
        for shape in shapes {
            for (x, y) in [(LEFT, 1.0), (PANEL_WIDTH / 2.0, 12.0), (RIGHT, 23.0)] {
                let found = click_on(shape.clone(), Target::Lock, x, y);
                assert_eq!(found, "[Click(Lock)]", "{shape:?} {x} {y}");
            }
        }
    }

    #[test]
    fn a_click_beside_the_line_of_a_level_selects_the_row() {
        let level = Level { of: Device::Sound, percent: 45, muted: false };
        let shape = || Shape::Level { name: Some("A".into()), level };
        let volume = Target::Volume(1);
        for x in [60.0, RIGHT] {
            assert_eq!(click_on(shape(), volume, x, 12.0), "[Select(Volume(1))]", "{x}");
        }
        assert_eq!(click_on(shape(), volume, LEFT, 12.0), "[Click(Volume(1))]");
        assert!(click_on(shape(), volume, 220.0, 12.0).starts_with("[Level(Volume(1), "));
        assert_eq!(click_on(shape(), Target::Brightness, LEFT, 12.0), "[Select(Brightness)]");
    }
}
