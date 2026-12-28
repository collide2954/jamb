//! The gray shapes in the places of data that still loads. All programs use the same ones, so that waiting always looks the
//! same.

use iced::widget::{container, row, space};
use iced::{Border, Center, Element, Fill, Padding};
use jamb_look::{Colors, ICON_SIZE, RADIUS, ROW_HEIGHT, SPACE, SPACE_INSIDE, TEXT_SIZE};

use crate::{measure, paint};

/// The shape in the place of a name. The real width is not known yet.
const NAME_WIDTH: f32 = 96.0;
const NAME_HEIGHT: f32 = 8.0;

/// The shape in the place of a switch, and in that of a level.
const SWITCH_WIDTH: f32 = 28.0;
const LEVEL_HEIGHT: f32 = 4.0;

/// A row whose content still loads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skeleton {
    /// A name alone, as in a heading or an action.
    Name,
    /// A name after its icon.
    Place,
    /// A level between its icon and its number.
    Level,
    /// A name with a switch at the end.
    Switch,
}

impl Skeleton {
    /// Returns a row with the shapes at the places of the real parts.
    pub fn view<'a, Message: 'a>(self, colors: Colors) -> Element<'a, Message> {
        let name = || shape(NAME_WIDTH, NAME_HEIGHT, colors);
        let image = || shape(ICON_SIZE, ICON_SIZE, colors);
        let fill = || space().width(Fill);
        let content = match self {
            Self::Name => row![name()],
            Self::Place => row![image(), name()],
            Self::Level => {
                let line = container(shape(Fill, LEVEL_HEIGHT, colors));
                let line = line.padding(Padding::ZERO.left(SPACE_INSIDE));
                row![image(), line, shape(measure("100%", TEXT_SIZE).ceil(), NAME_HEIGHT, colors)]
            }
            Self::Switch => row![name(), fill(), shape(SWITCH_WIDTH, ICON_SIZE, colors)],
        };
        let content = content.spacing(SPACE).height(ROW_HEIGHT).align_y(Center);
        container(content).padding([0.0, SPACE_INSIDE]).width(Fill).into()
    }
}

/// A gray shape in the place of an icon or a word.
pub fn shape<'a, Message: 'a>(
    width: impl Into<iced::Length>,
    height: f32,
    colors: Colors,
) -> Element<'a, Message> {
    let border = Border::default().rounded(RADIUS);
    let style = move |_: &_| container::Style { border, ..paint(colors.selected).into() };
    container(space()).width(width).height(height).style(style).into()
}
