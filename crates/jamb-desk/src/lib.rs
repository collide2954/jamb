//! The model of the desktop: its outputs, nine workspaces and their windows.
//!
//! The compositor owns the surfaces. It applies each user action to a [`Desk`] and then maps the windows as the desk
//! lists them, so the rules for windows need no Wayland connection to test.

mod desk;
mod open;
mod place;
mod rect;

pub use desk::{Desk, Output, WORKSPACES, Window, WindowId};
pub use place::{Direction, Place, Row, Side, Width};
pub use rect::Rect;

/// The free space in logical pixels on each side of a window. It starts outside the line of the window.
pub const GAP: i32 = 8;

/// The width of the line around a window. A [`Rect`] of a window does not include it.
pub const LINE: i32 = 1;
