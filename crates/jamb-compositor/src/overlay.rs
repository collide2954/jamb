//! The launcher, the panels of the bar and the dialogs of the desktop. One of them can be open, above all other windows and
//! with the keyboard.

use std::mem;
use std::time::{Duration, Instant};

use jamb_control::{BAR_HEIGHT, OpenPanel, PROMPT, Panel, SHARE};
use jamb_desk::{GAP, LINE};
use smithay::backend::input::KeyState;
use smithay::desktop::{PopupUngrabStrategy, Window};
use smithay::input::keyboard::Keycode;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::SERIAL_COUNTER;

use crate::frame::Edge;
use crate::session;
use crate::settings::List;
use crate::shell::is_surface_of;
use crate::state::Jamb;

/// The app ID of the launcher.
const LAUNCHER: &str = "jamb-launcher";

/// The layer above the bars and the cards.
const LAYER: u8 = 70;

/// The time in which the window has to appear.
const PATIENCE: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A list of the launcher, which starts for it.
    List(List),
    /// A panel. The notifications always run and read the state, and a program starts for each other panel.
    Panel(OpenPanel),
    /// The question which screen or window an app can have. It opens without a request of the user.
    Share,
    /// A question for a password. It also opens by itself, and only an answer closes it.
    Prompt,
}

impl Kind {
    const fn app_id(&self) -> &'static str {
        match self {
            Self::List(_) => LAUNCHER,
            Self::Panel(open) => open.panel.app_id(),
            Self::Share => SHARE,
            Self::Prompt => PROMPT,
        }
    }
}

#[derive(Debug)]
pub struct Overlay {
    number: u64,
    kind: Kind,
    started: Instant,
    window: Option<Window>,
    pub edge: Edge,
    /// The window has its first frame, and the keyboard focus.
    shown: bool,
    /// The keys since the start, which belong to this window and not to the one below it.
    keys: Vec<(Keycode, KeyState, u32)>,
}

impl Overlay {
    /// Returns true for the name of a window that can be an overlay.
    pub fn has_name(app_id: &str) -> bool {
        let is_panel = Panel::ALL.iter().any(|panel| panel.app_id() == app_id);
        matches!(app_id, LAUNCHER | SHARE | PROMPT) || is_panel
    }

    /// Returns the window as soon as it is on the screen.
    pub fn window(&self) -> Option<&Window> {
        self.window.as_ref().filter(|_| self.shown)
    }

    pub fn panel(&self) -> Option<&OpenPanel> {
        match &self.kind {
            Kind::Panel(panel) => Some(panel),
            Kind::List(_) | Kind::Share | Kind::Prompt => None,
        }
    }

    /// Returns true if the rest of the screen waits for an answer. A click or a key for another window would otherwise
    /// close the dialog in the middle of a password.
    pub fn is_modal(&self) -> bool {
        self.kind == Kind::Prompt && self.shown
    }

    pub fn owns(&self, surface: &WlSurface) -> bool {
        self.window.as_ref().is_some_and(|window| is_surface_of(window, surface))
    }
}

impl Jamb {
    /// Opens a list or a panel. If it is open already, this closes it.
    pub fn toggle_overlay(&mut self, kind: Kind) {
        if self.is_modal() {
            return;
        }
        let is_open = self.overlay.as_ref().is_some_and(|overlay| overlay.kind == kind);
        self.close_overlay();
        if is_open {
            return;
        }
        let started = match &kind {
            Kind::List(list) => session::launch(self, *list),
            Kind::Panel(open) if open.panel != Panel::Clock => session::open(self, open.panel),
            Kind::Panel(_) | Kind::Share | Kind::Prompt => true,
        };
        if !started {
            return;
        }
        let number = self.open_overlay(kind, None);
        let timer =
            self.events.insert_source(Timer::from_duration(PATIENCE), move |_, (), jamb| {
                let late = |overlay: &&Overlay| overlay.number == number && !overlay.shown;
                if let Some(overlay) = jamb.overlay.as_ref().filter(late) {
                    tracing::warn!("{} did not appear", overlay.kind.app_id());
                    jamb.close_overlay();
                }
                TimeoutAction::Drop
            });
        if let Err(error) = timer {
            tracing::error!("Could not start a timer: {error}");
        }
        self.report();
    }

    fn open_overlay(&mut self, kind: Kind, window: Option<Window>) -> u64 {
        if self.menu.as_ref().is_some_and(|menu| !menu.has_ended()) {
            self.end_grabs();
        }
        self.overlays += 1;
        self.overlay = Some(Overlay {
            number: self.overlays,
            kind,
            started: Instant::now(),
            window,
            edge: Edge::default(),
            shown: false,
            keys: Vec::new(),
        });
        self.overlays
    }

    /// Closes the menu of an app, and ends its grab or a drag.
    pub fn end_grabs(&mut self) {
        if let Some(mut menu) = self.menu.take().filter(|menu| !menu.has_ended()) {
            menu.ungrab(PopupUngrabStrategy::All);
        }
        // The grabs last until the app destroys its menu, and an app can be slow.
        let (keyboard, pointer) = (self.keyboard.clone(), self.pointer.clone());
        keyboard.unset_grab(self);
        pointer.unset_grab(self, SERIAL_COUNTER.next_serial(), self.milliseconds());
    }

    pub fn close_overlay(&mut self) {
        let Some(overlay) = self.overlay.take() else {
            return;
        };
        if let Some(window) = overlay.window {
            self.space.unmap_elem(&window);
            if let Some(toplevel) = window.toplevel() {
                toplevel.send_close();
            }
        }
        // The text for a window that never appeared must not reach the one below it.
        let keyboard = self.keyboard.clone();
        keyboard.set_focus(self, None, SERIAL_COUNTER.next_serial());
        for (code, state, time) in overlay.keys {
            self.key(code, state, time);
        }
        self.focus_keyboard();
        self.refresh_pointer();
        self.report();
        self.queue_draw();
    }

    pub fn is_modal(&self) -> bool {
        self.overlay.as_ref().is_some_and(Overlay::is_modal)
    }

    /// Closes the launcher or a panel, because the session is about to lock. A question for a password stays, because an
    /// app waits for its answer. The lock screen covers it.
    pub fn leave_overlay(&mut self) {
        if self.overlay.as_ref().is_some_and(|overlay| overlay.kind != Kind::Prompt) {
            self.close_overlay();
        }
    }

    /// Closes a panel, but not the launcher.
    pub fn close_panel(&mut self) {
        if self.overlay.as_ref().is_some_and(|overlay| overlay.panel().is_some()) {
            self.close_overlay();
        }
    }

    /// Keeps a key for a window that is about to appear.
    pub fn keep_key(&mut self, code: Keycode, state: KeyState, time: u32) -> bool {
        // The user does not expect a dialog, and types for the window below it.
        let is_expected = |kind: &Kind| !matches!(kind, Kind::Share | Kind::Prompt);
        let waits = |overlay: &&mut Overlay| !overlay.shown && is_expected(&overlay.kind);
        let Some(overlay) = self.overlay.as_mut().filter(waits) else {
            return false;
        };
        overlay.keys.push((code, state, time));
        true
    }

    /// Takes a new window of a component that has the name of an overlay.
    pub fn adopt_overlay(&mut self, window: &Window, app_id: &str) {
        window.override_z_index(LAYER);
        let dialog = match app_id {
            // The app gets a refusal, and can ask again.
            SHARE if !self.is_locked() && !self.is_modal() => Some(Kind::Share),
            PROMPT => Some(Kind::Prompt),
            _ => None,
        };
        if let Some(kind) = dialog {
            self.close_overlay();
            self.open_overlay(kind, Some(window.clone()));
            self.report();
            return;
        }
        match &mut self.overlay {
            Some(overlay) if overlay.window.is_none() && overlay.kind.app_id() == app_id => {
                overlay.window = Some(window.clone());
            }
            // The user has closed it before its window came, or the session is locked.
            _ => {
                if let Some(toplevel) = window.toplevel() {
                    toplevel.send_close();
                }
            }
        }
    }

    /// Handles a new frame. The result is false if the surface belongs to another window.
    pub fn commit_overlay(&mut self, surface: &WlSurface) -> bool {
        let Some(overlay) = self.overlay.as_mut().filter(|overlay| overlay.owns(surface)) else {
            return false;
        };
        let Some(window) = &overlay.window else {
            return false;
        };
        window.on_commit();
        if let Some(toplevel) = window.toplevel()
            && !toplevel.is_initial_configure_sent()
        {
            // The component knows the size that its content needs.
            toplevel.send_configure();
            return true;
        }
        let size = window.geometry().size;
        let first = !overlay.shown && size.w > 0 && size.h > 0;
        if first {
            overlay.shown = true;
            let took = overlay.started.elapsed().as_millis();
            tracing::debug!("{} appeared after {took} ms", overlay.kind.app_id());
        }
        self.place_overlay();
        if first {
            self.focus_keyboard();
            if self.is_modal() {
                self.refresh_pointer();
            }
            let keys = self.overlay.as_mut().map(|overlay| mem::take(&mut overlay.keys));
            for (code, state, time) in keys.into_iter().flatten() {
                self.key(code, state, time);
            }
        }
        true
    }

    /// Moves the window below the bar. A panel is at the right, and the others are in the middle.
    pub fn place_overlay(&mut self) {
        let Some(overlay) = &self.overlay else {
            return;
        };
        let output = match overlay.panel() {
            Some(panel) => self.desk.outputs().iter().find(|output| output.name == panel.output),
            None => self.desk.active_output(),
        };
        let Some(area) = output.map(|output| output.rect) else {
            // The monitor of the panel is disconnected.
            self.close_panel();
            return;
        };
        let Some(window) = overlay.window().cloned() else {
            return;
        };
        let width = window.geometry().size.w;
        let x = match overlay.kind {
            Kind::List(_) | Kind::Share | Kind::Prompt => area.x + (area.w - width) / 2,
            Kind::Panel(_) => area.right() - GAP - LINE - width,
        };
        self.space.map_element(window, (x, area.y + BAR_HEIGHT + GAP + LINE), false);
        self.queue_draw();
    }
}
