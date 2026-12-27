//! The parts in iced that the components of Jamb share.

pub mod clock;
pub mod level;
pub mod outputs;

use std::sync::Mutex;
use std::{process, thread};

pub use lucide_icons::Icon;

use iced::advanced::graphics::text::Paragraph;
use iced::advanced::text::{self, LineHeight, Paragraph as _, Shaping};
use iced::font::Weight;
use iced::futures::channel::mpsc::{UnboundedReceiver, unbounded};
use iced::widget::{Text, button, text as label};
use iced::{Background, Border, Font, Pixels, Settings, Size};
use jamb_control::{State, States};
use jamb_look::{Color, Colors, FONT, ICON_SIZE, RADIUS, TEXT_SIZE};
use lucide_icons::LUCIDE_FONT_BYTES;

/// The font of a heading.
pub const BOLD: Font = Font { weight: Weight::Bold, ..Font::with_name(FONT) };

/// Returns the settings of a program with its name.
pub fn settings(name: &str) -> Settings {
    Settings {
        id: Some(name.into()),
        default_font: Font::with_name(FONT),
        default_text_size: Pixels(TEXT_SIZE),
        ..Settings::default()
    }
}

/// Returns the settings of a program that shows icons.
pub fn settings_with_icons(name: &str) -> Settings {
    Settings { fonts: vec![LUCIDE_FONT_BYTES.into()], ..settings(name) }
}

/// Shows an icon of Lucide.
pub fn icon<'a>(icon: Icon) -> Text<'a> {
    // The line height keeps the icon in the middle of its row.
    label(char::from(icon)).font(Font::with_name("lucide")).size(ICON_SIZE).line_height(1.0)
}

/// Moves a value into the start function of iced, which runs only once.
pub fn once<T>(value: T) -> impl Fn() -> T {
    let value = Mutex::new(Some(value));
    move || {
        let taken = value.lock().ok().and_then(|mut value| value.take());
        taken.unwrap_or_else(|| process::exit(1))
    }
}

/// Reads the states of the compositor in a thread. A message without a state is the last one.
pub fn listen<Message: Send + 'static>(
    states: States,
    message: fn(Option<State>) -> Message,
) -> UnboundedReceiver<Message> {
    let (sender, receiver) = unbounded();
    thread::spawn(move || {
        for state in states.map_while(Result::ok) {
            if sender.unbounded_send(message(Some(state))).is_err() {
                return;
            }
        }
        let _ = sender.unbounded_send(message(None));
    });
    receiver
}

pub fn paint(color: Color) -> iced::Color {
    iced::Color::from_rgba(color.red, color.green, color.blue, color.opacity)
}

/// The look of a button without a background of its own, as in a bar or in a row of tools.
pub fn flat(colors: Colors, selected: bool, status: button::Status) -> button::Style {
    let background = match status {
        _ if selected => Some(colors.selected),
        button::Status::Hovered | button::Status::Pressed => Some(colors.hovered),
        _ => None,
    };
    button::Style {
        background: background.map(|color| Background::Color(paint(color))),
        text_color: paint(colors.text),
        border: Border::default().rounded(RADIUS),
        ..button::Style::default()
    }
}

fn paragraph(content: &str, size: f32, font: Font, width: Option<f32>) -> Paragraph {
    let wrapping = if width.is_some() { WRAPPING } else { text::Wrapping::None };
    Paragraph::with_text(text::Text {
        content,
        bounds: Size::new(width.unwrap_or(f32::INFINITY), f32::INFINITY),
        size: Pixels(size),
        line_height: LineHeight::default(),
        font,
        align_x: text::Alignment::Left,
        align_y: iced::alignment::Vertical::Top,
        shaping: Shaping::Advanced,
        wrapping,
    })
}

/// The wrapping of a text with more than one line.
pub const WRAPPING: text::Wrapping = text::Wrapping::WordOrGlyph;

/// Returns the width of a line of text.
pub fn measure(content: &str, size: f32) -> f32 {
    paragraph(content, size, Font::with_name(FONT), None).min_width()
}

/// Returns the width of a line of bold text.
pub fn measure_bold(content: &str) -> f32 {
    paragraph(content, TEXT_SIZE, BOLD, None).min_width()
}

/// Returns the height of a text that wraps at a width.
pub fn measure_height(content: &str, width: f32) -> f32 {
    paragraph(content, TEXT_SIZE, Font::with_name(FONT), Some(width)).min_height()
}

/// Cuts a string at its end until it fits into a width.
pub fn cut(text: &str, width: f32, measure: impl Fn(&str) -> f32) -> String {
    if measure(text) <= width {
        return text.to_owned();
    }
    let ends: Vec<usize> = text.char_indices().map(|(index, _)| index).collect();
    let shortened = |end: usize| format!("{}…", text.get(..end).unwrap_or_default().trim_end());
    let fitting = ends.partition_point(|end| measure(&shortened(*end)) <= width);
    fitting
        .checked_sub(1)
        .and_then(|last| ends.get(last))
        .map_or_else(String::new, |end| shortened(*end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_name_is_cut_at_its_end() {
        #[expect(clippy::cast_precision_loss, reason = "The texts are short")]
        let measure = |text: &str| text.chars().count() as f32 * 10.0;
        assert_eq!(cut("Straße", 60.0, measure), "Straße");
        assert_eq!(cut("Straße", 50.0, measure), "Stra…");
        assert_eq!(cut("a b", 25.0, measure), "a…");
        assert_eq!(cut("abc", 5.0, measure), "");
        assert_eq!(cut("", 5.0, measure), "");
    }
}
