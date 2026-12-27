//! The look of a card and of the panel.

use iced::font::Weight;
use iced::widget::scrollable::{self, Scrollbar};
use iced::widget::text::Wrapping;
use iced::widget::{Column, Row, button, column, container, mouse_area, row, space, text};
use iced::{Alignment, Background, Border, Color, Element, Fill, Font};
use jamb_look::{
    Colors, HEADER_HEIGHT, RADIUS, ROW_HEIGHT, SMALL_TEXT_SIZE, SPACE, SPACE_INSIDE, TEXT_SIZE,
};
use jamb_widgets::{
    BOLD, Icon, WRAPPING, cut, flat, icon, measure, measure_bold, measure_height, paint,
};
use jiff::civil::{Date, DateTime};

use crate::month::{self, WEEKS};
use crate::store::Notification;
use crate::{List, Message};

/// The width of a card and of the panel.
pub const WIDTH: f32 = 360.0;

/// The highest number of lines of a text on a card and in the list.
pub const CARD_LINES: u8 = 4;
pub const ROW_LINES: u8 = 2;

/// The name of the scrolling area.
pub const ROWS: &str = "rows";

/// The width of a line between two areas.
const LINE: f32 = 1.0;

/// The highest visible part of the list.
const LONGEST: f32 = 360.0;

/// The height of the month with its title and the names of the days.
#[expect(clippy::cast_precision_loss, reason = "The number of weeks is small")]
const MONTH_HEIGHT: f32 = HEADER_HEIGHT + (WEEKS as f32 + 1.0) * ROW_HEIGHT + SPACE;

/// The width of a text in a notification.
const TEXT_WIDTH: f32 = WIDTH - 2.0 * SPACE;

/// A notification as it fits on the screen.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: u32,
    pub height: f32,
    app: String,
    time: String,
    title: String,
    body: String,
    body_height: f32,
    /// The keys and the names of the buttons.
    buttons: Vec<(String, String)>,
}

impl Entry {
    pub fn new(notification: &Notification, now: DateTime, lines: u8) -> Self {
        let time = month::short(notification.time, now);
        let small = |text: &str| measure(text, SMALL_TEXT_SIZE);
        let app_width = TEXT_WIDTH - ROW_HEIGHT - 2.0 * SPACE - small(&time);
        let line = measure_height("A", TEXT_WIDTH);
        // Without a title, the text takes its place.
        let (title, body) = if notification.title.is_empty() {
            (&notification.body, "")
        } else {
            (&notification.title, notification.body.as_str())
        };
        let longest = f32::from(lines) * line + 0.5;
        let body = cut(body, longest, |text| measure_height(text, TEXT_WIDTH));
        let body_height =
            if body.is_empty() { 0.0 } else { measure_height(&body, TEXT_WIDTH).ceil() };
        let buttons = fitting(&notification.buttons);
        let buttons_height = if buttons.is_empty() { 0.0 } else { SPACE + ROW_HEIGHT };
        Self {
            id: notification.id,
            height: SPACE_INSIDE + 2.0 * ROW_HEIGHT + body_height + buttons_height + SPACE,
            app: cut(&notification.app, app_width, small),
            time,
            title: cut(&title.replace('\n', " "), TEXT_WIDTH, measure_bold),
            body,
            body_height,
            buttons,
        }
    }
}

/// Cuts the names of the buttons so that all of them fit side by side.
fn fitting(buttons: &[(String, String)]) -> Vec<(String, String)> {
    #[expect(clippy::cast_precision_loss, reason = "The number of buttons is small")]
    let count = buttons.len().max(1) as f32;
    let width = (TEXT_WIDTH - (count - 1.0) * SPACE) / count - 2.0 * SPACE;
    let name = |name: &str| cut(name, width, |text| measure(text, TEXT_SIZE));
    buttons.iter().map(|(key, label)| (key.clone(), name(label))).collect()
}

/// Returns the height of the visible part of the list.
fn rows_height(entries: &[Entry]) -> f32 {
    (top(entries, entries.len()) - LINE).clamp(0.0, LONGEST)
}

/// Returns the position of a row in the list. A line is between two rows.
fn top(entries: &[Entry], index: usize) -> f32 {
    entries.iter().take(index).map(|entry| entry.height + LINE).sum()
}

pub fn list_height(entries: &[Entry]) -> f32 {
    let below = if entries.is_empty() { HEADER_HEIGHT } else { LINE + HEADER_HEIGHT };
    MONTH_HEIGHT + LINE + rows_height(entries) + below
}

/// Returns the offset at which a row is completely visible, as near as possible to the present one.
pub fn reveal(entries: &[Entry], index: usize, offset: f32) -> f32 {
    let height = entries.get(index).map_or(0.0, |entry| entry.height);
    let top = top(entries, index);
    offset.max(top + height - rows_height(entries)).min(top)
}

pub fn card(entry: &Entry, colors: Colors) -> Element<'_, Message> {
    let id = entry.id;
    mouse_area(notification(entry, colors, false))
        .on_enter(Message::Enter(id))
        .on_exit(Message::Leave(id))
        .into()
}

/// A notification. A click on it runs its default action.
fn notification(entry: &Entry, colors: Colors, selected: bool) -> Element<'_, Message> {
    let id = entry.id;
    let (color, dim) = if selected {
        (colors.fill_text, colors.fill_text)
    } else {
        (colors.text, colors.dim_text)
    };
    let small = |content| text(content).size(SMALL_TEXT_SIZE).color(paint(dim));
    let close = button(container(icon(Icon::X)).center(Fill))
        .padding(0)
        .width(ROW_HEIGHT)
        .height(ROW_HEIGHT)
        .on_press(Message::Dismiss(id))
        .style(move |_, status| button::Style {
            text_color: paint(dim),
            ..on(selected, colors, status)
        });
    let head = row![small(&entry.app), space().width(Fill), small(&entry.time), close]
        .spacing(SPACE)
        .height(ROW_HEIGHT)
        .align_y(Alignment::Center);
    let title = text(&entry.title).font(BOLD).wrapping(Wrapping::None);
    let body = text(&entry.body).wrapping(WRAPPING).height(entry.body_height);
    let mut content = column![head, container(title).center_y(ROW_HEIGHT), body];
    if !entry.buttons.is_empty() {
        let buttons = entry.buttons.iter().map(|(key, name)| {
            let label = container(text(name).wrapping(Wrapping::None)).center_y(Fill);
            button(label)
                .padding([0.0, SPACE])
                .height(ROW_HEIGHT)
                .on_press(Message::Activate(id, Some(key.clone())))
                .style(move |_, status| filled(selected, colors, status))
                .into()
        });
        let buttons = Row::with_children(buttons).spacing(SPACE);
        content = content.push(space().height(SPACE)).push(container(buttons).align_right(Fill));
    }
    let content = container(content.width(Fill))
        .padding(iced::Padding::from([0.0, SPACE]).top(SPACE_INSIDE).bottom(SPACE));
    button(content)
        .padding(0)
        .width(Fill)
        .height(entry.height)
        .on_press(Message::Activate(id, None))
        .style(move |_, status| {
            let style = if selected {
                fill(colors.accent_fill)
            } else {
                button::Style { border: Border::default(), ..flat(colors, false, status) }
            };
            button::Style { text_color: paint(color), ..style }
        })
        .into()
}

fn fill(color: jamb_look::Color) -> button::Style {
    button::Style { background: Some(Background::Color(paint(color))), ..button::Style::default() }
}

/// The look of a small button on a row, which can have the color of the selection.
fn on(selected: bool, colors: Colors, status: button::Status) -> button::Style {
    let pointed = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let color = match (pointed, selected) {
        (false, _) => return button::Style::default(),
        (true, true) => colors.fill_text.with_opacity(0.2),
        (true, false) => colors.selected,
    };
    button::Style { border: Border::default().rounded(RADIUS), ..fill(color) }
}

/// The look of a button with a gray background.
fn filled(selected: bool, colors: Colors, status: button::Status) -> button::Style {
    let pointed = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let (base, color) = if selected {
        (colors.fill_text.with_opacity(0.2), colors.fill_text)
    } else {
        (colors.selected, colors.text)
    };
    let background = if pointed { color.with_opacity(0.2) } else { base };
    button::Style {
        text_color: paint(color),
        border: Border::default().rounded(RADIUS),
        ..fill(background)
    }
}

fn line<'a>(colors: Colors) -> Element<'a, Message> {
    container(space()).width(Fill).height(LINE).style(move |_| paint(colors.line).into()).into()
}

/// The panel with the month and the notifications.
pub fn list(list: &List, now: DateTime, colors: Colors) -> Element<'_, Message> {
    let month = calendar(list, now.date(), colors);
    if list.entries.is_empty() {
        let nothing = text("No notifications").color(paint(colors.dim_text));
        let nothing = container(nothing).padding([0.0, SPACE]).center_y(HEADER_HEIGHT);
        return column![month, line(colors), nothing].into();
    }
    let rows = list.entries.iter().enumerate().flat_map(|(index, entry)| {
        let selected = list.selected == Some(entry.id);
        let line = (index > 0).then(|| line(colors));
        line.into_iter().chain([notification(entry, colors, selected)])
    });
    let bar = Scrollbar::new().width(SPACE_INSIDE).scroller_width(SPACE_INSIDE).margin(0);
    let rows = scrollable::Scrollable::with_direction(
        Column::with_children(rows).width(Fill),
        scrollable::Direction::Vertical(bar),
    )
    .id(ROWS)
    .height(rows_height(&list.entries))
    .on_scroll(|view| Message::Scrolled(view.absolute_offset().y))
    .style(move |theme, status| {
        let rail = scrollable::Rail {
            background: None,
            border: Border::default(),
            scroller: scrollable::Scroller {
                background: Background::Color(paint(colors.dim_text)),
                border: Border::default(),
            },
        };
        let default = scrollable::default(theme, status);
        scrollable::Style { vertical_rail: rail, ..default }
    });
    let keys = text("Shift+Delete").size(SMALL_TEXT_SIZE).color(paint(colors.dim_text));
    let clear = row![text("Clear"), keys].spacing(SPACE).align_y(Alignment::Center);
    let clear = button(container(clear).center_y(Fill))
        .padding([0.0, SPACE])
        .height(ROW_HEIGHT)
        .on_press(Message::Clear)
        .style(move |_, status| flat(colors, false, status));
    let clear =
        container(clear).padding([0.0, SPACE_INSIDE]).align_right(Fill).center_y(HEADER_HEIGHT);
    column![month, line(colors), rows, line(colors), clear].into()
}

/// The month, with the numbers of the weeks at the left.
fn calendar(list: &List, today: Date, colors: Colors) -> Element<'_, Message> {
    let turn = |shape, months| {
        button(container(icon(shape)).center(Fill))
            .padding(0)
            .width(ROW_HEIGHT)
            .height(ROW_HEIGHT)
            .on_press(Message::Turn(months))
            .style(move |_, status| flat(colors, false, status))
    };
    let title = container(text(month::title(list.month)).font(BOLD)).center(Fill);
    let title = button(title)
        .padding(0)
        .width(Fill)
        .height(ROW_HEIGHT)
        .on_press(Message::Today)
        .style(move |_, status| flat(colors, false, status));
    let head = row![turn(Icon::ChevronLeft, -1), title, turn(Icon::ChevronRight, 1)]
        .spacing(SPACE_INSIDE)
        .height(HEADER_HEIGHT)
        .align_y(Alignment::Center);
    let small = |content: String| {
        let content = text(content).size(SMALL_TEXT_SIZE).color(paint(colors.dim_text));
        container(content).center(Fill).height(ROW_HEIGHT)
    };
    let weeks = month::weeks(list.month, list.first_weekday);
    let names = weeks.first().into_iter().flat_map(|week| week.days);
    let names =
        names.map(|day| small(jiff::fmt::strtime::format("%a", day).unwrap_or_default()).into());
    let names = Row::with_children([space().width(Fill).into()].into_iter().chain(names));
    let weeks = weeks.into_iter().map(|week| {
        let days = week.days.into_iter().map(|day| {
            let color = if day.first_of_month() == list.month.first_of_month() {
                colors.text
            } else {
                colors.dim_text
            };
            let weight = if day == today { Weight::Bold } else { Weight::Normal };
            let number = text(day.day().to_string()).font(Font { weight, ..BOLD });
            let background = if day == today { paint(colors.selected) } else { Color::TRANSPARENT };
            container(number.color(paint(color)))
                .center(Fill)
                .height(ROW_HEIGHT)
                .style(move |_| container::Style {
                    background: Some(Background::Color(background)),
                    border: Border::default().rounded(RADIUS),
                    ..container::Style::default()
                })
                .into()
        });
        let number = small(week.number.to_string()).into();
        Row::with_children([number].into_iter().chain(days)).into()
    });
    container(column![head, names, Column::with_children(weeks)])
        .padding(iced::Padding::from([0.0, SPACE_INSIDE]).bottom(SPACE))
        .height(MONTH_HEIGHT)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Request, Store};

    fn time() -> DateTime {
        "2026-12-27T14:32:00".parse().unwrap()
    }

    fn entry(request: Request, lines: u8) -> Entry {
        let mut store = Store::default();
        store.add(1, request, time());
        Entry::new(store.get(1).unwrap(), time(), lines)
    }

    #[test]
    fn a_long_text_ends_after_its_lines() {
        let body = "word ".repeat(300);
        let short = entry(Request { title: "Title".into(), ..Request::default() }, CARD_LINES);
        let long = |lines| {
            entry(Request { title: "T".into(), body: body.clone(), ..Request::default() }, lines)
        };
        assert!(short.body.is_empty() && long(CARD_LINES).body.ends_with('…'));
        assert!(short.height < long(ROW_LINES).height);
        assert!(long(ROW_LINES).height < long(CARD_LINES).height);
        assert!(long(CARD_LINES).height < 160.0);
    }

    #[test]
    fn a_text_without_a_title_becomes_the_title() {
        let entry = entry(Request { body: "one\ntwo".into(), ..Request::default() }, CARD_LINES);
        assert_eq!((entry.title.as_str(), entry.body.as_str()), ("one two", ""));
    }

    #[test]
    fn three_long_buttons_fit_side_by_side() {
        let action = |key: &str| (key.to_owned(), "A very long name for a button".to_owned());
        let actions = vec![action("a"), action("b"), action("c")];
        let entry = entry(Request { actions, ..Request::default() }, CARD_LINES);
        let widths = entry.buttons.iter().map(|(_, name)| measure(name, TEXT_SIZE) + 2.0 * SPACE);
        assert!(widths.sum::<f32>() + 2.0 * SPACE <= TEXT_WIDTH);
    }

    #[test]
    fn the_list_scrolls_only_as_far_as_necessary() {
        let entry = entry(Request { title: "Title".into(), ..Request::default() }, ROW_LINES);
        let height = entry.height + LINE;
        let entries = vec![entry; 20];
        let close = |one: f32, other: f32| (one - other).abs() < 0.01;
        assert!(close(reveal(&entries, 0, 0.0), 0.0));
        assert!(close(reveal(&entries, 1, 0.0), 0.0));
        assert!(close(reveal(&entries, 19, 0.0), 20.0 * height - LINE - LONGEST));
        assert!(close(reveal(&entries, 2, 500.0), 2.0 * height));
        assert!(close(reveal(&entries[..2], 1, 0.0), 0.0));
    }
}
