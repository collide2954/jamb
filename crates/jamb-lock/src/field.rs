//! The password field.

use iced::advanced::layout::{Layout, Limits, Node};
use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Clipboard, Shell, Widget, renderer, text};
use iced::keyboard::{self, Key, Modifiers, key::Named};
use iced::widget::{TextInput, text_input};
use iced::{Event, Length, Rectangle, Size, mouse};

/// A text field that Escape clears.
///
/// The field of iced loses the focus on Escape. A message that restores it comes after the next letters, which are then
/// missing in the password. So this widget changes Escape into the keys that delete the whole text.
pub struct Field<'a, Message, Theme, Renderer>(pub TextInput<'a, Message, Theme, Renderer>)
where
    Theme: text_input::Catalog,
    Renderer: text::Renderer;

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for Field<'_, Message, Theme, Renderer>
where
    Message: Clone,
    Theme: text_input::Catalog,
    Renderer: text::Renderer,
{
    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let mut send = |event: &Event| {
            self.0.update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
        };
        match clearing_keys(event) {
            Some(keys) => keys.iter().for_each(send),
            None => send(event),
        }
    }

    fn size(&self) -> Size<Length> {
        Widget::size(&self.0)
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &Limits) -> Node {
        Widget::layout(&mut self.0, tree, renderer, limits)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        Widget::draw(&self.0, tree, renderer, theme, style, layout, cursor, viewport);
    }

    fn tag(&self) -> tree::Tag {
        self.0.tag()
    }

    fn state(&self) -> tree::State {
        self.0.state()
    }

    fn children(&self) -> Vec<Tree> {
        self.0.children()
    }

    fn diff(&self, tree: &mut Tree) {
        self.0.diff(tree);
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        self.0.operate(tree, layout, renderer, operation);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.0.mouse_interaction(tree, layout, cursor, viewport, renderer)
    }
}

/// Returns Ctrl+End and Ctrl+Backspace for Escape. In a field with hidden text, these two delete everything.
fn clearing_keys(event: &Event) -> Option<[Event; 4]> {
    let Event::Keyboard(keyboard::Event::KeyPressed {
        key: Key::Named(Named::Escape),
        physical_key,
        location,
        modifiers,
        repeat,
        ..
    }) = event
    else {
        return None;
    };
    let press = |key| {
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Named(key),
            modified_key: Key::Named(key),
            physical_key: *physical_key,
            location: *location,
            modifiers: Modifiers::CTRL,
            text: None,
            repeat: *repeat,
        })
    };
    // The field of iced reads the modifiers from these events only.
    let hold = |modifiers| Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers));
    Some([hold(Modifiers::CTRL), press(Named::End), press(Named::Backspace), hold(*modifiers)])
}

#[cfg(test)]
mod tests {
    use std::slice;

    use iced::advanced::clipboard;
    use iced::advanced::widget::operation::focusable;
    use iced::keyboard::{Location, key};
    use iced::{Font, Pixels, Point, Theme};

    use super::*;

    fn press(key: Key, text: Option<&str>) -> Event {
        Event::Keyboard(keyboard::Event::KeyPressed {
            modified_key: key.clone(),
            key,
            physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
            location: Location::Standard,
            modifiers: Modifiers::empty(),
            text: text.map(Into::into),
            repeat: false,
        })
    }

    fn letter(letter: &str) -> Event {
        press(Key::Character(letter.into()), Some(letter))
    }

    /// Sends all events before the program can handle a message, and returns the last text.
    fn type_at_once(start: &str, events: &[Event]) -> String {
        type_with(&(), start, events, mouse::Cursor::Unavailable)
    }

    fn type_with<Renderer: text::Renderer<Font = Font>>(
        renderer: &Renderer,
        start: &str,
        events: &[Event],
        cursor: mouse::Cursor,
    ) -> String {
        let id = "password";
        let input =
            text_input::<_, Theme, Renderer>("", start).id(id).secure(true).on_input(|text| text);
        let mut field = Field(input.font(Font::DEFAULT).size(Pixels(13.0)));
        let mut tree = Tree::new(&field as &dyn Widget<_, _, _>);
        let node =
            field.layout(&mut tree, renderer, &Limits::new(Size::ZERO, Size::new(240.0, 24.0)));
        let layout = Layout::new(&node);
        field.operate(&mut tree, layout, renderer, &mut focusable::focus::<()>(id.into()));
        let mut messages = Vec::new();
        let area = node.bounds();
        for event in events {
            let mut shell = Shell::new(&mut messages);
            let clipboard = &mut clipboard::Null;
            field.update(&mut tree, event, layout, cursor, renderer, clipboard, &mut shell, &area);
        }
        messages.pop().unwrap_or_else(|| start.into())
    }

    #[test]
    fn escape_deletes_the_text_and_keeps_the_next_letters() {
        let escape = press(Key::Named(Named::Escape), None);
        assert_eq!(type_at_once("", &[letter("a"), letter("b")]), "ab");
        assert_eq!(type_at_once("ab", slice::from_ref(&escape)), "");
        assert_eq!(type_at_once("", &[escape.clone(), letter("a"), letter("b")]), "ab");
        let left = press(Key::Named(Named::ArrowLeft), None);
        assert_eq!(type_at_once("abc", &[left, escape, letter("d"), letter("e")]), "de");
    }

    #[test]
    fn a_click_right_after_a_letter_moves_the_cursor() {
        let renderer = iced::Renderer::new(Font::DEFAULT, Pixels(13.0));
        let click = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
        for (x, expected) in [(1.0, "cab"), (200.0, "abc")] {
            let cursor = mouse::Cursor::Available(Point::new(x, 12.0));
            let events = [letter("b"), click.clone(), letter("c")];
            assert_eq!(type_with(&renderer, "a", &events, cursor), expected);
        }
    }
}
