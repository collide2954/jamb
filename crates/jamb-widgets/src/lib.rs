//! The parts in iced that the components of Jamb share.

pub mod clock;
pub mod form;
pub mod level;
pub mod outputs;
mod progress;
mod skeleton;
pub mod slider;
pub mod status;
#[cfg(feature = "testing")]
pub mod testing;

use std::sync::Mutex;
use std::{io, process, thread};

pub use lucide_icons::Icon;
pub use progress::{LINE_HEIGHT, progress};
pub use skeleton::{Skeleton, shape};

use iced::advanced::graphics::text::Paragraph;
use iced::advanced::text::{self, LineHeight, Paragraph as _, Shaping};
use iced::font::Weight;
use iced::futures::channel::mpsc::{UnboundedReceiver, unbounded};
use iced::widget::scrollable::{self, Scrollable, Scrollbar};
use iced::widget::{Text, button, container, space, stack, text as label};
use iced::{Background, Border, Element, Fill, Font, Pixels, Settings, Size};
use jamb_control::{Sender, State, States};
use jamb_look::{Color, Colors, FONT, ICON_SIZE, RADIUS, SPACE_INSIDE, TEXT_SIZE};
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

/// Shows an icon for the network. The full shape of a weak signal stays visible behind it, because a single dot is hard to
/// see.
pub fn network<'a, Message: 'a>(shape: Icon, color: Color) -> Element<'a, Message> {
    let is_weak = matches!(shape, Icon::WifiZero | Icon::WifiLow | Icon::WifiHigh);
    let behind = is_weak.then(|| icon(Icon::Wifi).color(paint(color.with_opacity(0.3))));
    let front = icon(shape).color(paint(color));
    match behind {
        Some(behind) => stack![behind, front].into(),
        None => front.into(),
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

/// Returns the result of a component after its end. The end of the compositor also breaks the connection of iced, and only
/// a break without that is a fault, after which systemd starts the component again.
pub fn end(result: iced::Result) -> iced::Result {
    match result {
        Err(iced::Error::EventLoopFailed(_)) if !answers(jamb_control::connect()) => Ok(()),
        result => result,
    }
}

/// Returns whether the compositor sends its state.
fn answers(connection: io::Result<(Sender, States)>) -> bool {
    connection.is_ok_and(|(_, mut states)| states.next().is_some_and(|state| state.is_ok()))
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

/// The width of a line between two areas.
pub const LINE: f32 = 1.0;

/// A line over the full width.
pub fn line<'a, Message: 'a>(colors: Colors) -> Element<'a, Message> {
    container(space()).width(Fill).height(LINE).style(move |_| paint(colors.line).into()).into()
}

/// The look of a button that is an area of one color.
pub fn fill(color: Color) -> button::Style {
    button::Style { background: Some(Background::Color(paint(color))), ..button::Style::default() }
}

/// The look of a button with a gray background. On a selected row, it has the color of the text there.
pub fn filled(selected: bool, colors: Colors, status: button::Status) -> button::Style {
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

/// A list with more rows than its height. The thin mark at the right is above the edge of the list, so that the rows have the
/// same width without it.
pub fn scroll<'a, Message: 'a>(
    content: Element<'a, Message>,
    colors: Colors,
) -> Scrollable<'a, Message> {
    let width = SPACE_INSIDE / 2.0;
    let bar = Scrollbar::new().width(width).scroller_width(width).margin(width / 2.0);
    let direction = scrollable::Direction::Vertical(bar);
    Scrollable::with_direction(content, direction).style(move |theme, status| {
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
    })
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

/// Returns a width that also fits any other digits in this text. A new number then moves nothing beside it.
pub fn steady(content: &str) -> f32 {
    let digits = ('0'..='9').map(|digit| (digit, measure(&digit.to_string(), TEXT_SIZE)));
    let widest = digits.max_by(|(_, one), (_, other)| one.total_cmp(other));
    let widest = widest.map_or('0', |(digit, _)| digit);
    measure(
        &content.replace(|letter: char| letter.is_ascii_digit(), &widest.to_string()),
        TEXT_SIZE,
    )
    .ceil()
}

/// Returns the width of a line of bold text.
pub fn measure_bold(content: &str) -> f32 {
    paragraph(content, TEXT_SIZE, BOLD, None).min_width()
}

/// Returns the height of a text that wraps at a width.
pub fn measure_height(content: &str, width: f32) -> f32 {
    paragraph(content, TEXT_SIZE, Font::with_name(FONT), Some(width)).min_height()
}

/// Keeps the entries of a list at their places while the user looks at it, so that a click does not hit another one. A new
/// entry comes after all others.
pub fn keep_places<T>(old: &[T], new: &mut [T], is_same: impl Fn(&T, &T) -> bool) {
    let place = |entry: &T| old.iter().position(|other| is_same(other, entry));
    new.sort_by_cached_key(|entry| place(entry).unwrap_or(usize::MAX));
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
    use std::io::Write;
    use std::os::unix::net::UnixListener;

    use super::*;

    #[test]
    fn only_a_compositor_that_sends_its_state_still_runs() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("control");
        assert!(!answers(jamb_control::connect_to(&path)));

        let listener = UnixListener::bind(&path).unwrap();
        let connection = jamb_control::connect_to(&path);
        let (mut compositor, _) = listener.accept().unwrap();
        compositor.write_all(&jamb_control::encode(&State::default()).unwrap()).unwrap();
        assert!(answers(connection));

        // The compositor ends without an answer.
        let connection = jamb_control::connect_to(&path);
        drop(listener);
        assert!(!answers(connection));
    }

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

    #[test]
    fn the_entries_keep_their_places() {
        for (old, new, expected) in [
            ("", "abc", "abc"),
            ("abc", "cab", "abc"),
            ("abc", "cb", "bc"),
            ("abc", "xcayb", "abcxy"),
        ] {
            let mut list: Vec<char> = new.chars().collect();
            keep_places(&old.chars().collect::<Vec<char>>(), &mut list, char::eq);
            assert_eq!(list.into_iter().collect::<String>(), expected, "{old} {new}");
        }
    }

    #[test]
    fn each_time_of_a_day_has_the_same_width() {
        let width = |hour, minute| steady(&format!("Sun, Dec 27 {hour:02}:{minute:02}"));
        let expected = width(0, 0);
        for (hour, minute) in (0..24).flat_map(|hour| (0..60).map(move |minute| (hour, minute))) {
            assert!((width(hour, minute) - expected).abs() < 0.01, "{hour}:{minute}");
            let text = format!("Sun, Dec 27 {hour:02}:{minute:02}");
            assert!(measure(&text, TEXT_SIZE) <= expected, "{text}");
        }
    }
}
