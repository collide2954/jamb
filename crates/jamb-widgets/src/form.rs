//! The controls of a dialog.

use iced::widget::{button, checkbox, container, mouse_area, row, space, text, text_input};
use iced::{Background, Border, Center, Element, Fill, Font};
use jamb_look::{
    Color, Colors, ICON_SIZE, RADIUS, RING_WIDTH, ROW_HEIGHT, SMALL_TEXT_SIZE, SPACE, TEXT_SIZE,
};

use crate::{Icon, LINE, fill, flat, icon, paint};

/// A field for a password, with a button that shows it.
#[derive(Debug)]
pub struct Password<'a, Message, OnInput = fn(String) -> Message> {
    /// The name of the field for the focus.
    pub id: &'static str,
    /// The text in an empty field.
    pub placeholder: String,
    pub value: &'a str,
    pub is_shown: bool,
    pub on_input: OnInput,
    pub on_submit: Message,
    /// The message of the button. Without it, the field has none.
    pub on_show: Option<Message>,
}

impl<'a, Message, OnInput> Password<'a, Message, OnInput>
where
    Message: Clone + 'a,
    OnInput: Fn(String) -> Message + Clone + 'a,
{
    pub fn view(self, colors: Colors) -> Element<'a, Message> {
        let input = text_input(&self.placeholder, self.value)
            .id(self.id)
            .secure(!self.is_shown)
            .on_input(self.on_input.clone())
            .on_paste(self.on_input)
            .on_submit(self.on_submit)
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
        let shape = if self.is_shown { Icon::EyeOff } else { Icon::Eye };
        let eye = self.on_show.map(|message| {
            button(container(icon(shape)).center(Fill))
                .padding(0)
                .width(ROW_HEIGHT)
                .height(ROW_HEIGHT - 2.0 * LINE)
                .on_press(message)
                .style(move |_, status| flat(colors, false, status))
        });
        let content = container(row![input, eye].align_y(Center)).center_y(ROW_HEIGHT).width(Fill);
        let border = Border::default().rounded(RADIUS).width(LINE).color(paint(colors.line));
        content.style(move |_| container::Style { border, ..container::Style::default() }).into()
    }
}

/// A row with a box, its label and the keys for it. A click at any point of the row changes the box, unless there is no
/// message.
pub fn check<'a, Message: Clone + 'a>(
    label: &'a str,
    keys: &'a str,
    checked: bool,
    message: Option<Message>,
    has_ring: bool,
    colors: Colors,
) -> Element<'a, Message> {
    let toggle = message.clone();
    let shape = checkbox(checked)
        .label(label)
        .size(ICON_SIZE)
        .spacing(SPACE)
        .text_size(TEXT_SIZE)
        .icon(checkbox::Icon {
            font: Font::with_name("lucide"),
            code_point: char::from(Icon::Check),
            size: None,
            line_height: text::LineHeight::Relative(1.0),
            shaping: text::Shaping::Basic,
        })
        .on_toggle_maybe(toggle.map(|message| move |_| message.clone()))
        .style(move |_, _| {
            let (background, border) = if checked {
                (colors.accent_fill, colors.accent_fill)
            } else {
                (colors.surface, colors.dim_text)
            };
            let (width, border) =
                if has_ring { (RING_WIDTH, colors.accent) } else { (LINE, border) };
            checkbox::Style {
                background: paint(background).into(),
                icon_color: paint(colors.fill_text),
                border: Border::default().rounded(RADIUS).width(width).color(paint(border)),
                text_color: Some(paint(colors.text)),
            }
        });
    let keys =
        (!keys.is_empty()).then(|| text(keys).size(SMALL_TEXT_SIZE).color(paint(colors.dim_text)));
    let content = row![shape, keys, space().width(Fill)].spacing(SPACE).align_y(Center);
    let area = mouse_area(container(content).center_y(Fill));
    match message {
        Some(message) => area.on_press(message).into(),
        None => area.into(),
    }
}

/// The look of the button that runs the action of a dialog. It is gray while it does nothing.
pub fn main_button(color: Color, colors: Colors, status: button::Status) -> button::Style {
    let border = Border::default().rounded(RADIUS);
    if status == button::Status::Disabled {
        let text_color = paint(colors.dim_text);
        return button::Style { text_color, border, ..fill(colors.selected) };
    }
    let pointed = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let light = colors.fill_text.with_opacity(if pointed { 0.1 } else { 0.0 });
    button::Style { text_color: paint(colors.fill_text), border, ..fill(light.over(color)) }
}

/// Adds the ring of the control with the keyboard focus.
pub fn with_ring(style: button::Style, has_ring: bool, colors: Colors) -> button::Style {
    let ring = style.border.width(RING_WIDTH).color(paint(colors.accent));
    button::Style { border: if has_ring { ring } else { style.border }, ..style }
}

#[cfg(test)]
mod tests {
    use iced::{Point, Size};
    use jamb_control::Scheme;

    use super::*;
    use crate::testing::click;

    #[test]
    fn a_click_anywhere_in_its_row_changes_the_box_once() {
        let size = Size::new(300.0, ROW_HEIGHT);
        let clicks = |message: Option<u8>, x, y| {
            let row =
                check("Remember", "Space", false, message, false, jamb_look::colors(Scheme::Light));
            click(row, size, Point::new(x, y)).len()
        };
        for (x, y) in [(2.0, 2.0), (8.0, 12.0), (40.0, 12.0), (298.0, 1.0), (298.0, 23.0)] {
            assert_eq!((clicks(Some(1), x, y), clicks(None, x, y)), (1, 0), "{x} {y}");
        }
        assert_eq!(clicks(Some(1), 40.0, 30.0), 0);
    }
}
