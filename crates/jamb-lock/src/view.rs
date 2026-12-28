//! The content of the lock screen.

use iced::widget::{Space, button, column, container, row, stack, text, text_input};
use iced::{Background, Border, Center, Element, Fill, Theme};
use jamb_control::{Level, Unread};
use jamb_look::{
    Colors, ICON_SIZE, RADIUS, ROW_HEIGHT, SPACE, SPACE_GROUPS, SPACE_INSIDE, TEXT_SIZE,
    WINDOW_RADIUS,
};
use jamb_status::battery::Battery;
use jamb_status::music::{Control, Music};
use jamb_status::network::Network;
use jamb_widgets::{
    BOLD, Icon, clock, cut, flat, icon, level, measure, paint, progress, shape, status, steady,
};

use crate::field::Field;
use crate::password::Refusal;
use crate::{FIELD, Lock, Message};

/// The size of the clock, which is the only large text of Jamb. It has to be readable from some distance.
const CLOCK_SIZE: f32 = 64.0;

const FIELD_WIDTH: f32 = 240.0;

/// The widest title of a piece of music.
const TITLE_WIDTH: f32 = 320.0;

/// The highest number of apps with new notifications.
const APPS: usize = 5;

pub fn screen(lock: &Lock, colors: Colors) -> Element<'_, Message> {
    let time = text(clock::text(lock.now, "%H:%M")).size(CLOCK_SIZE).line_height(1.0);
    let date = text(clock::text(lock.now, "%A, %B %-d"));
    let passed = lock.check.map(|start| lock.frame.saturating_duration_since(start));
    let center = column![
        time,
        Space::new().height(SPACE),
        date,
        Space::new().height(SPACE_GROUPS),
        field(lock, colors),
        progress(passed, FIELD_WIDTH, colors),
        Space::new().height(SPACE_INSIDE),
        text(hint(lock.refusal.as_ref(), lock.state.caps_lock)),
    ]
    .align_x(Center);
    // The level is above the other rows, and the last one keeps its height without music, so that nothing moves.
    let below = column![
        lock.state.level.map(|level| level_card(level, colors)),
        notifications(&lock.state.unread),
        container(lock.music.as_ref().map(|music| player(music, colors))).height(ROW_HEIGHT),
    ]
    .spacing(SPACE)
    .align_x(Center);
    stack![
        container(center).center(Fill),
        container(computer(lock.network, lock.battery, colors)).padding(SPACE).align_right(Fill),
        container(below).padding(SPACE_GROUPS).center_x(Fill).align_bottom(Fill),
    ]
    .into()
}

/// The card with a level. The compositor draws the edge of this card only around a window.
fn level_card<'a>(level: Level, colors: Colors) -> Element<'a, Message> {
    let border = Border::default().rounded(WINDOW_RADIUS).width(1).color(paint(colors.line));
    let style = container::Style { border, ..paint(colors.surface).into() };
    container(level::card(level, colors)).style(move |_| style).into()
}

fn field(lock: &Lock, colors: Colors) -> Element<'_, Message> {
    let style = move |_: &Theme, _| text_input::Style {
        background: Background::Color(paint(colors.surface)),
        border: Border::default().rounded(RADIUS).width(1).color(paint(colors.line)),
        icon: paint(colors.text),
        placeholder: paint(colors.dim_text),
        value: paint(colors.text),
        selection: paint(colors.accent.with_opacity(0.3)),
    };
    let input = text_input("Password", &lock.password)
        .id(FIELD)
        .secure(true)
        .on_input(Message::Password)
        .on_paste(Message::Password)
        .on_submit(Message::Submit)
        .size(TEXT_SIZE)
        .padding([SPACE_INSIDE, SPACE])
        .width(FIELD_WIDTH)
        .style(style);
    Element::new(Field(input))
}

/// Returns the text below the field. An empty text keeps the place of the others.
fn hint(refusal: Option<&Refusal>, caps_lock: bool) -> &str {
    match refusal {
        Some(Refusal::Reason(reason)) => reason,
        _ if caps_lock => "Caps Lock is on",
        Some(Refusal::Wrong) => "Wrong password",
        None => "",
    }
}

fn computer<'a>(
    network: Option<Network>,
    battery: Option<Battery>,
    colors: Colors,
) -> Element<'a, Message> {
    let battery = battery.map(|battery| {
        let percent = format!("{}%", battery.percent);
        let width = steady(&percent);
        row![icon(status::battery(battery)), text(percent).width(width)]
            .spacing(SPACE_INSIDE)
            .align_y(Center)
    });
    let image = |network| jamb_widgets::network(status::network(network), colors.text);
    // The service answers a moment after the start.
    let network = network.map_or_else(|| shape(ICON_SIZE, ICON_SIZE, colors), image);
    row![network, battery].spacing(SPACE_GROUPS).align_y(Center).into()
}

/// The number of new notifications for each app, never their text.
fn notifications(unread: &[Unread]) -> Option<Element<'_, Message>> {
    if unread.is_empty() {
        return None;
    }
    let (shown, others) = unread.split_at(unread.len().min(APPS));
    let apps = shown.iter().map(|other| (other.app.as_str(), other.count));
    let count = others.iter().map(|other| other.count).sum();
    let others = (!others.is_empty()).then_some(("Others", count));
    let items = apps.chain(others).map(|(name, count)| {
        let name = if name.is_empty() { "Unknown app" } else { name };
        let name = cut(name, TITLE_WIDTH / 2.0, |text| measure(text, TEXT_SIZE));
        row![text(name), text(count).font(BOLD)].spacing(SPACE_INSIDE).into()
    });
    let content = row![icon(Icon::Bell)].extend(items).spacing(SPACE_GROUPS);
    Some(content.align_y(Center).into())
}

fn player(music: &Music, colors: Colors) -> Element<'_, Message> {
    let control = |shown, control| {
        button(container(icon(shown)).center(ROW_HEIGHT))
            .padding(0)
            .style(move |_, status| flat(colors, false, status))
            .on_press(Message::Control(control))
    };
    let shown = if music.playing { Icon::Pause } else { Icon::Play };
    let next = music.can_go_next.then(|| control(Icon::SkipForward, Control::Next));
    let title = cut(&music.title, TITLE_WIDTH, |text| measure(text, TEXT_SIZE));
    row![
        icon(Icon::Music),
        Space::new().width(SPACE),
        text(title),
        Space::new().width(SPACE),
        control(shown, Control::PlayPause),
        next,
    ]
    .align_y(Center)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_is_more_important_than_a_key() {
        let reason = Refusal::Reason("The account is locked".into());
        assert_eq!(hint(Some(&reason), true), "The account is locked");
        assert_eq!(hint(Some(&Refusal::Wrong), true), "Caps Lock is on");
        assert_eq!(hint(Some(&Refusal::Wrong), false), "Wrong password");
        assert_eq!(hint(None, false), "");
    }
}
