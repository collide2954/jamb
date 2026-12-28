//! The card with the volume or the brightness, which appears after a key.

use iced::widget::{Space, container, row, space, stack, text};
use iced::{Alignment, Border, Center, Element, Fill, FillPortion, Size};
use jamb_control::Level;
use jamb_look::{Colors, ICON_SIZE, SPACE};

use crate::{icon, measure, paint, status};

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
        container(icon(status::level(level)).color(paint(color))).center_x(ICON_SIZE),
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
