//! A view without a window, for the tests.

use iced::advanced::clipboard;
use iced::mouse::{Button, Cursor, Event};
use iced::{Element, Font, Pixels, Point, Renderer, Size, Theme};
use iced_runtime::UserInterface;
use iced_runtime::user_interface::Cache;
use jamb_look::{FONT, TEXT_SIZE};

/// Clicks on a point of a view, and returns the messages.
pub fn click<Message>(view: Element<'_, Message>, size: Size, point: Point) -> Vec<Message> {
    let mut renderer = Renderer::new(Font::with_name(FONT), Pixels(TEXT_SIZE));
    let mut messages = Vec::new();
    let mut interface: UserInterface<'_, Message, Theme, Renderer> =
        UserInterface::build(view, size, Cache::new(), &mut renderer);
    let events = [
        Event::CursorMoved { position: point },
        Event::ButtonPressed(Button::Left),
        Event::ButtonReleased(Button::Left),
    ];
    let _ = interface.update(
        &events.map(iced::Event::Mouse),
        Cursor::Available(point),
        &mut renderer,
        &mut clipboard::Null,
        &mut messages,
    );
    messages
}
