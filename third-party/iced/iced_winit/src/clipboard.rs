//! Access the clipboard.

use crate::core::clipboard::Kind;
use winit::event_loop::OwnedDisplayHandle;

/// A buffer for short-term storage and transfer within and between
/// applications.
pub struct Clipboard {
    state: State,
}

enum State {
    Connected {
        clipboard: window_clipboard::Clipboard,
        // Held until drop to satisfy the safety invariants of
        // `window_clipboard::Clipboard`.
        //
        // Note that the field ordering is load-bearing.
        #[allow(dead_code)]
        display: OwnedDisplayHandle,
    },
    Unavailable,
}

impl Clipboard {
    /// Creates a new [`Clipboard`] for all the windows of the given display.
    ///
    /// A program must keep it until its end. On Wayland, the display server can
    /// offer a selection to a clipboard that is closing. libwayland ignores the
    /// offer without taking its identifier, so the next offer has the wrong
    /// one and ends the connection of the whole program.
    pub fn connect(display: OwnedDisplayHandle) -> Clipboard {
        // SAFETY: The display handle will stay alive throughout the entire
        // lifetime of the `window_clipboard::Clipboard` because we hold
        // the `OwnedDisplayHandle` together with `State`, and enum variant
        // fields get dropped in declaration order.
        #[allow(unsafe_code)]
        let clipboard =
            unsafe { window_clipboard::Clipboard::connect(&display) };

        let state = match clipboard {
            Ok(clipboard) => State::Connected { clipboard, display },
            Err(_) => State::Unavailable,
        };

        Clipboard { state }
    }

    /// Creates a new [`Clipboard`] that isn't associated with a display.
    /// This clipboard will never contain a copied value.
    pub fn unconnected() -> Clipboard {
        Clipboard {
            state: State::Unavailable,
        }
    }

    /// Reads the current content of the [`Clipboard`] as text.
    pub fn read(&self, kind: Kind) -> Option<String> {
        match &self.state {
            State::Connected { clipboard, .. } => match kind {
                Kind::Standard => clipboard.read().ok(),
                Kind::Primary => clipboard.read_primary().and_then(Result::ok),
            },
            State::Unavailable => None,
        }
    }

    /// Writes the given text contents to the [`Clipboard`].
    pub fn write(&mut self, kind: Kind, contents: String) {
        match &mut self.state {
            State::Connected { clipboard, .. } => {
                let result = match kind {
                    Kind::Standard => clipboard.write(contents),
                    Kind::Primary => {
                        clipboard.write_primary(contents).unwrap_or(Ok(()))
                    }
                };

                match result {
                    Ok(()) => {}
                    Err(error) => {
                        log::warn!("error writing to clipboard: {error}");
                    }
                }
            }
            State::Unavailable => {}
        }
    }

    /// Returns whether the [`Clipboard`] has a connection to the display.
    pub fn is_connected(&self) -> bool {
        matches!(self.state, State::Connected { .. })
    }
}

impl crate::core::Clipboard for Clipboard {
    fn read(&self, kind: Kind) -> Option<String> {
        self.read(kind)
    }

    fn write(&mut self, kind: Kind, contents: String) {
        self.write(kind, contents);
    }
}
