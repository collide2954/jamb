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

/// The gap in logical pixels between placed windows, and between them and the edges of the screen.
pub const GAP: i32 = 4;
