//! The parts in iced that the components of Jamb share.

use std::sync::Mutex;
use std::{process, thread};

use iced::advanced::graphics::text::Paragraph;
use iced::advanced::text::{self, LineHeight, Paragraph as _, Shaping};
use iced::futures::channel::mpsc::{UnboundedReceiver, unbounded};
use iced::{Font, Pixels, Settings, Size};
use jamb_control::{State, States};
use jamb_look::{Color, FONT, TEXT_SIZE};

/// Returns the settings of a program with its name.
pub fn settings(name: &str) -> Settings {
    Settings {
        id: Some(name.into()),
        default_font: Font::with_name(FONT),
        default_text_size: Pixels(TEXT_SIZE),
        ..Settings::default()
    }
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

/// Returns the width of a line of text.
pub fn measure(content: &str, size: f32) -> f32 {
    Paragraph::with_text(text::Text {
        content,
        bounds: Size::INFINITE,
        size: Pixels(size),
        line_height: LineHeight::default(),
        font: Font::with_name(FONT),
        align_x: text::Alignment::Left,
        align_y: iced::alignment::Vertical::Top,
        shaping: Shaping::Advanced,
        wrapping: text::Wrapping::None,
    })
    .min_width()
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
