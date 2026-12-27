//! The card with the volume or the brightness, which appears after a key.

use iced::widget::{Space, container, row, space, stack, text};
use iced::{Alignment, Border, Center, Element, Fill, FillPortion, Size};
use jamb_control::{Device, Level};
use jamb_look::{Colors, ICON_SIZE, SPACE};
use lucide_icons::Icon;

use crate::{icon, measure, paint};

/// The size of the card.
pub const SIZE: Size = Size::new(240.0, ICON_SIZE + 2.0 * SPACE);

/// The height of the line that shows the level.
const LINE: f32 = 4.0;

/// Shows an icon, the level as a line, and its number.
pub fn card<'a, Message: 'a>(level: Level, colors: Colors) -> Element<'a, Message> {
    // The gray line of a silent device shows the volume that comes back.
    let color = if level.muted { colors.dim_text } else { colors.text };
    let line = |color| {
        container(space()).width(Fill).height(LINE).style(move |_| container::Style {
            border: Border::default().rounded(LINE / 2.0),
            ..paint(color).into()
        })
    };
    let filled = u16::from(level.percent.min(100));
    // A part with the size 0 would still take some space.
    let filled = row![
        (filled > 0).then(|| container(line(color)).width(FillPortion(filled))),
        (filled < 100).then(|| Space::new().width(FillPortion(100 - filled))),
    ];
    let number = text(format!("{}%", level.percent)).color(paint(color));
    let widest = measure("100%", jamb_look::TEXT_SIZE).ceil();
    let content = row![
        container(icon(shape(level)).color(paint(color))).center_x(ICON_SIZE),
        stack![line(colors.selected), filled].width(Fill),
        number.width(widest).align_x(Alignment::End),
    ];
    container(content.spacing(SPACE).align_y(Center))
        .padding([0.0, SPACE])
        .width(SIZE.width)
        .height(SIZE.height)
        .align_y(Center)
        .into()
}

const fn shape(level: Level) -> Icon {
    match (level.of, level.percent) {
        (Device::Sound, _) if level.muted => Icon::VolumeX,
        (Device::Sound, 0) => Icon::Volume,
        (Device::Sound, 1..50) => Icon::Volume1,
        (Device::Sound, _) => Icon::Volume2,
        (Device::Microphone, _) if level.muted => Icon::MicOff,
        (Device::Microphone, _) => Icon::Mic,
        (Device::Screen, _) => Icon::Sun,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icon_shows_the_device_and_its_state() {
        for (of, percent, muted, expected) in [
            (Device::Sound, 0, false, Icon::Volume),
            (Device::Sound, 45, false, Icon::Volume1),
            (Device::Sound, 130, false, Icon::Volume2),
            (Device::Sound, 45, true, Icon::VolumeX),
            (Device::Microphone, 45, false, Icon::Mic),
            (Device::Microphone, 45, true, Icon::MicOff),
            (Device::Screen, 5, false, Icon::Sun),
        ] {
            let shape = shape(Level { of, percent, muted });
            assert_eq!(char::from(shape), char::from(expected), "{of:?} {percent} {muted}");
        }
    }
}
