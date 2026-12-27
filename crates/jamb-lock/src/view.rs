//! The content of the lock screen.

use std::time::Duration;

use iced::widget::{Space, button, column, container, row, space, stack, text, text_input};
use iced::{Background, Border, Center, Element, Fill, Theme};
use jamb_control::{Level, Unread};
use jamb_look::{
    Colors, RADIUS, ROW_HEIGHT, SPACE, SPACE_GROUPS, SPACE_INSIDE, TEXT_SIZE, WINDOW_RADIUS,
};
use jamb_status::battery::Battery;
use jamb_status::music::{Control, Music};
use jamb_status::network::Network;
use jamb_widgets::{BOLD, Icon, clock, cut, flat, icon, level, measure, paint};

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

/// The time until a line shows that the check still runs, and the time of one pass of this line.
const WAIT: Duration = Duration::from_millis(300);
const PASS: Duration = Duration::from_millis(900);
const LINE_WIDTH: f32 = 60.0;
const LINE_HEIGHT: f32 = 2.0;

pub fn screen(lock: &Lock, colors: Colors) -> Element<'_, Message> {
    let time = text(clock::text(lock.now, "%H:%M")).size(CLOCK_SIZE).line_height(1.0);
    let date = text(clock::text(lock.now, "%A, %B %-d"));
    let center = column![
        time,
        Space::new().height(SPACE),
        date,
        Space::new().height(SPACE_GROUPS),
        field(lock, colors),
        waiting(lock, colors),
        Space::new().height(SPACE_INSIDE),
        text(hint(lock.refusal.as_ref(), lock.state.caps_lock)),
    ]
    .align_x(Center);
    // The level is above the other rows, so that they keep their places.
    let below = column![
        lock.state.level.map(|level| level_card(level, colors)),
        notifications(&lock.state.unread),
        lock.music.as_ref().map(|music| player(music, colors)),
    ]
    .spacing(SPACE)
    .align_x(Center);
    stack![
        container(center).center(Fill),
        container(status(lock.network, lock.battery)).padding(SPACE).align_right(Fill),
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
    let checks = lock.check.is_some();
    let style = move |_: &Theme, _| text_input::Style {
        background: Background::Color(paint(colors.surface)),
        border: Border::default().rounded(RADIUS).width(1).color(paint(colors.line)),
        icon: paint(colors.text),
        placeholder: paint(colors.dim_text),
        value: paint(colors.text),
        selection: paint(colors.accent.with_opacity(0.3)),
    };
    let input = text_input(if checks { "Checking" } else { "Password" }, &lock.password)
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

/// The line that moves below the field during a long check.
fn waiting(lock: &Lock, colors: Colors) -> Element<'_, Message> {
    let passed = lock.check.map(|start| lock.frame.saturating_duration_since(start));
    let Some(time) = passed.and_then(|passed| passed.checked_sub(WAIT)) else {
        return Space::new().height(LINE_HEIGHT).into();
    };
    let line = container(space())
        .width(LINE_WIDTH)
        .height(LINE_HEIGHT)
        .style(move |_| paint(colors.accent).into());
    let start = Space::new().width(position(time) * (FIELD_WIDTH - LINE_WIDTH));
    container(row![start, line]).width(FIELD_WIDTH).into()
}

/// Returns the place of the line between 0 and 1. It moves there and back.
fn position(time: Duration) -> f32 {
    let passes = time.as_secs_f32() / PASS.as_secs_f32();
    1.0 - (passes.rem_euclid(2.0) - 1.0).abs()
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

fn status<'a>(network: Network, battery: Option<Battery>) -> Element<'a, Message> {
    let battery = battery.map(|battery| {
        row![icon(battery_icon(battery)), text(format!("{}%", battery.percent))]
            .spacing(SPACE_INSIDE)
            .align_y(Center)
    });
    row![icon(network_icon(network)), battery].spacing(SPACE_GROUPS).align_y(Center).into()
}

const fn battery_icon(battery: Battery) -> Icon {
    match battery.percent {
        _ if battery.charging => Icon::BatteryCharging,
        0..10 => Icon::BatteryWarning,
        10..40 => Icon::BatteryLow,
        40..80 => Icon::BatteryMedium,
        _ => Icon::BatteryFull,
    }
}

const fn network_icon(network: Network) -> Icon {
    match network {
        Network::Disconnected => Icon::WifiOff,
        Network::Connecting => Icon::WifiSync,
        Network::Wired => Icon::EthernetPort,
        Network::Wireless(0..25) => Icon::WifiZero,
        Network::Wireless(25..50) => Icon::WifiLow,
        Network::Wireless(50..75) => Icon::WifiHigh,
        Network::Wireless(_) => Icon::Wifi,
        Network::Other => Icon::Smartphone,
    }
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

    #[test]
    fn the_line_moves_there_and_back() {
        for (passes, expected) in [(0.0, 0.0), (0.5, 0.5), (1.0, 1.0), (1.5, 0.5), (2.0, 0.0)] {
            let place = position(PASS.mul_f32(passes));
            assert!((place - expected).abs() < 1e-4, "{passes}: {place}");
        }
    }

    #[test]
    fn a_low_battery_has_another_icon() {
        let battery = |percent, charging| Battery { percent, charging, discharging: !charging };
        assert_eq!(char::from(battery_icon(battery(5, false))), char::from(Icon::BatteryWarning));
        assert_eq!(char::from(battery_icon(battery(5, true))), char::from(Icon::BatteryCharging));
        assert_eq!(char::from(battery_icon(battery(100, false))), char::from(Icon::BatteryFull));
        assert_eq!(char::from(network_icon(Network::Wireless(100))), char::from(Icon::Wifi));
    }
}
