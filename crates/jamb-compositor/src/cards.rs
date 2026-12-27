//! The cards with notifications, below each other at the top right, and the card with a level at the lower edge.

use jamb_control::BAR_HEIGHT;
use jamb_desk::{GAP, LINE};
use smithay::desktop::Window;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::{RegionAttributes, SurfaceAttributes, with_states};

use crate::frame::Edge;
use crate::shell::is_surface_of;
use crate::state::Jamb;

/// The layer of the cards, above the bars and below the launcher.
const LAYER: u8 = 65;

/// The layer of the card with a level, above the launcher and the panels.
const LEVEL_LAYER: u8 = 75;

#[derive(Debug)]
pub struct Card {
    pub window: Window,
    pub edge: Edge,
    /// The card shows a level and no notification.
    is_level: bool,
}

impl Jamb {
    /// Takes the window of a new notification or of a level.
    pub fn adopt_card(&mut self, window: Window, is_level: bool) {
        window.override_z_index(if is_level { LEVEL_LAYER } else { LAYER });
        self.cards.push(Card { window, edge: Edge::default(), is_level });
    }

    /// Handles a new frame. The result is false if the surface belongs to another window.
    pub fn commit_card(&mut self, surface: &WlSurface) -> bool {
        let Some(card) = self.cards.iter().find(|card| is_surface_of(&card.window, surface)) else {
            return false;
        };
        card.window.on_commit();
        if card.is_level {
            // A click goes to the window below, such as a video with its buttons at the lower edge.
            with_states(surface, |states| {
                let mut attributes = states.cached_state.get::<SurfaceAttributes>();
                attributes.current().input_region = Some(RegionAttributes::default());
            });
        }
        if let Some(toplevel) = card.window.toplevel()
            && !toplevel.is_initial_configure_sent()
        {
            // The card knows the size that its text needs.
            toplevel.send_configure();
        }
        self.place_cards();
        true
    }

    /// Puts the cards on the active output, the oldest notification at the top.
    pub fn place_cards(&mut self) {
        let Some(area) = self.desk.active_output().map(|output| output.rect) else {
            return;
        };
        let mut y = area.y + BAR_HEIGHT + GAP + LINE;
        for card in &self.cards {
            let size = card.window.geometry().size;
            // A card without its first frame has no size.
            if size.w <= 0 || size.h <= 0 {
                continue;
            }
            if card.is_level {
                let x = area.x + (area.w - size.w) / 2;
                let y = area.bottom() - GAP - LINE - size.h;
                self.space.map_element(card.window.clone(), (x, y), false);
            } else {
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
