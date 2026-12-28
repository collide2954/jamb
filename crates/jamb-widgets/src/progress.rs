//! The line that moves below a password field during a long check.

use std::time::Duration;

use iced::widget::{Space, container, row, space};
use iced::{Element, Length};
use jamb_look::Colors;

use crate::paint;

/// The time until a line shows that the check still runs, and the time of one pass of this line.
const WAIT: Duration = Duration::from_millis(300);
const PASS: Duration = Duration::from_millis(900);
const LINE_WIDTH: f32 = 60.0;
pub const LINE_HEIGHT: f32 = 2.0;

/// Returns the line, or its place without a check. The time is that since the start of the check.
pub fn progress<'a, Message: 'a>(
    passed: Option<Duration>,
    width: f32,
    colors: Colors,
) -> Element<'a, Message> {
    let Some(time) = passed.and_then(|passed| passed.checked_sub(WAIT)) else {
        return Space::new().height(LINE_HEIGHT).into();
    };
    let line = container(space())
        .width(LINE_WIDTH)
        .height(LINE_HEIGHT)
        .style(move |_| paint(colors.accent).into());
    let start = Space::new().width(position(time) * (width - LINE_WIDTH));
    container(row![start, line]).width(Length::Fixed(width)).into()
}

/// Returns the place of the line between 0 and 1. It moves there and back.
fn position(time: Duration) -> f32 {
    let passes = time.as_secs_f32() / PASS.as_secs_f32();
    1.0 - (passes.rem_euclid(2.0) - 1.0).abs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_moves_there_and_back() {
        for (passes, expected) in [(0.0, 0.0), (0.5, 0.5), (1.0, 1.0), (1.5, 0.5), (2.0, 0.0)] {
            let place = position(PASS.mul_f32(passes));
            assert!((place - expected).abs() < 1e-4, "{passes}: {place}");
        }
    }
}
