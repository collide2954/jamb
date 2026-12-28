//! A line with a round handle that changes a level. The pointer moves the handle, also outside the line.
//!
//! The slider of iced also takes the arrow keys while the pointer is on it. In a list, these keys move the selection.

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::widget::{Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell};
use iced::mouse::{self, Cursor, Interaction};
use iced::{Border, Color, Element, Event, Fill, Length, Point, Rectangle, Size};
use jamb_look::ROW_HEIGHT;

/// The height of the line.
const LINE: f32 = 4.0;

/// The size of the handle.
const HANDLE: f32 = 12.0;

/// Shows a level between 0 and 100. A higher one is at the end of the line.
pub fn slider<'a, Message: 'a>(
    percent: u8,
    color: Color,
    rest: Color,
    change: impl Fn(u8) -> Message + 'a,
) -> Element<'a, Message> {
    Element::new(Slider { percent: percent.min(100), color, rest, change: Box::new(change) })
}

struct Slider<'a, Message> {
    percent: u8,
    /// The color of the handle and of the line before it.
    color: Color,
    rest: Color,
    change: Box<dyn Fn(u8) -> Message + 'a>,
}

#[derive(Default)]
struct State {
    is_dragged: bool,
}

/// Returns the level at a position. The middle of the handle is then below the pointer.
#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "It is at most 100")]
fn level_at(at: Point, bounds: Rectangle) -> u8 {
    let part = (at.x - bounds.x - HANDLE / 2.0) / (bounds.width - HANDLE).max(1.0);
    (part.clamp(0.0, 1.0) * 100.0).round() as u8
}

impl<Message, Theme, Renderer: renderer::Renderer> Widget<Message, Theme, Renderer>
    for Slider<'_, Message>
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Fill, ROW_HEIGHT.into())
    }

    fn layout(&mut self, _: &mut Tree, _: &Renderer, limits: &layout::Limits) -> layout::Node {
        layout::atomic(limits, Fill, ROW_HEIGHT)
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: Cursor,
        _: &Renderer,
        _: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let bounds = layout.bounds();
        let position = match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let position = cursor.position_over(bounds);
                state.is_dragged = position.is_some();
                position
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                state.is_dragged = false;
                None
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) if state.is_dragged => {
                cursor.land().position()
            }
            _ => None,
        };
        if let Some(position) = position {
            let level = level_at(position, bounds);
            if level != self.percent {
                self.percent = level;
                shell.publish((self.change)(level));
            }
            shell.capture_event();
        }
    }

    fn draw(
        &self,
        _: &Tree,
        renderer: &mut Renderer,
        _: &Theme,
        _: &renderer::Style,
        layout: Layout<'_>,
        _: Cursor,
        _: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let offset = (bounds.width - HANDLE).max(0.0) * f32::from(self.percent) / 100.0;
        let middle = bounds.center_y();
        let mut fill = |x, width, height: f32, color: Color| {
            let bounds = Rectangle { x, y: middle - height / 2.0, width, height };
            let border = Border::default().rounded(height / 2.0);
            renderer.fill_quad(Quad { bounds, border, ..Quad::default() }, color);
        };
        fill(bounds.x, bounds.width, LINE, self.rest);
        fill(bounds.x, offset + HANDLE / 2.0, LINE, self.color);
        fill(bounds.x + offset, HANDLE, HANDLE, self.color);
    }

    fn mouse_interaction(
        &self,
        _: &Tree,
        _: Layout<'_>,
        _: Cursor,
        _: &Rectangle,
        _: &Renderer,
    ) -> Interaction {
        Interaction::Idle
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ends_of_the_line_are_the_ends_of_the_level() {
        let bounds = Rectangle { x: 20.0, y: 0.0, width: 112.0, height: ROW_HEIGHT };
        for (x, level) in [(-50.0, 0), (20.0, 0), (26.0, 0), (76.0, 50), (126.0, 100), (900.0, 100)]
        {
            assert_eq!(level_at(Point::new(x, 5.0), bounds), level, "{x}");
        }
        let narrow = Rectangle { width: 3.0, ..bounds };
        assert_eq!(level_at(Point::new(90.0, 5.0), narrow), 100);
    }
}
