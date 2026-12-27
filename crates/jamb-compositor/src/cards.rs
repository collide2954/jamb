//! The cards with notifications, below each other at the top right.

use jamb_control::BAR_HEIGHT;
use jamb_desk::{GAP, LINE};
use smithay::desktop::Window;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;

use crate::render::Line;
use crate::shell::is_surface_of;
use crate::state::Jamb;

/// The layer of the cards, above the bars and below the launcher.
const LAYER: u8 = 65;

#[derive(Debug)]
pub struct Card {
    pub window: Window,
    pub line: Line,
}

impl Jamb {
    /// Takes the window of a new notification.
    pub fn adopt_card(&mut self, window: Window) {
        window.override_z_index(LAYER);
        self.cards.push(Card { window, line: Line::default() });
    }

    /// Handles a new frame. The result is false if the surface belongs to another window.
    pub fn commit_card(&mut self, surface: &WlSurface) -> bool {
        let Some(card) = self.cards.iter().find(|card| is_surface_of(&card.window, surface)) else {
            return false;
        };
        card.window.on_commit();
        if let Some(toplevel) = card.window.toplevel()
            && !toplevel.is_initial_configure_sent()
        {
            // The card knows the size that its text needs.
            toplevel.send_configure();
        }
        self.place_cards();
        true
    }

    /// Puts the cards on the active output, the oldest one at the top.
    pub fn place_cards(&mut self) {
        let Some(area) = self.desk.active_output().map(|output| output.rect) else {
            return;
        };
        let mut y = area.y + BAR_HEIGHT + GAP + LINE;
        for card in &self.cards {
            let size = card.window.geometry().size;
            // A card without its first frame has no size.
            if size.w > 0 && size.h > 0 {
                let x = area.right() - GAP - LINE - size.w;
                self.space.map_element(card.window.clone(), (x, y), false);
                y += size.h + 2 * LINE + GAP;
            }
        }
        self.queue_draw();
    }

    pub fn close_card(&mut self, surface: &WlSurface) {
        let closed = |card: &Card| is_surface_of(&card.window, surface);
        if let Some(index) = self.cards.iter().position(closed) {
            let card = self.cards.remove(index);
            self.space.unmap_elem(&card.window);
        }
    }
}
